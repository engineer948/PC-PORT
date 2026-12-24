// SPDX-License-Identifier: GPL-3.0-or-later
//! Hand-computed expected values for every non-branch instruction of
//! `docs/ARCH_MIPS.md` §4. The arithmetic is written out in the comments.

mod common;

use common::*;
use pc_port_arch_mips::isa::*;
use pc_port_arch_mips::{
    TRAP_ADEL, TRAP_ADES, TRAP_BREAK, TRAP_OV, TRAP_RI, TRAP_SYSCALL, TRAP_TR,
};

const NEG1: u64 = u64::MAX;

fn alu3(op: Alu3, a: u64, b: u64) -> u64 {
    run1(
        Op::Alu3 {
            op,
            rd: V0,
            rs: A0,
            rt: A1,
        },
        &[(A0, a), (A1, b)],
    )
    .r(V0)
}
fn alu3_trap(op: Alu3, a: u64, b: u64) {
    trap1(
        Op::Alu3 {
            op,
            rd: V0,
            rs: A0,
            rt: A1,
        },
        &[(A0, a), (A1, b), (V0, 0x5555)],
        TRAP_OV,
    );
}
fn shift(op: Shift, x: u64, sa: u8) -> u64 {
    run1(
        Op::Shift {
            op,
            rd: V0,
            rt: A0,
            sa,
        },
        &[(A0, x)],
    )
    .r(V0)
}
fn shiftv(op: ShiftV, x: u64, s: u64) -> u64 {
    run1(
        Op::ShiftV {
            op,
            rd: V0,
            rt: A0,
            rs: A1,
        },
        &[(A0, x), (A1, s)],
    )
    .r(V0)
}
fn imm(op: AluImm, a: u64, imm: u16) -> u64 {
    run1(
        Op::AluImm {
            op,
            rt: V0,
            rs: A0,
            imm,
        },
        &[(A0, a)],
    )
    .r(V0)
}
fn imm_trap(op: AluImm, a: u64, imm: u16) {
    trap1(
        Op::AluImm {
            op,
            rt: V0,
            rs: A0,
            imm,
        },
        &[(A0, a), (V0, 7)],
        TRAP_OV,
    );
}

#[test]
fn add_addu_sub_subu() {
    // 3 + 4 = 7
    assert_eq!(alu3(Alu3::Add, 3, 4), 7);
    // ADDU: 0x7FFFFFFF + 1 = 0x80000000 (32-bit) → sx32 = 0xFFFFFFFF_80000000
    assert_eq!(alu3(Alu3::Addu, 0x7FFF_FFFF, 1), 0xFFFF_FFFF_8000_0000);
    // ADDU ignores the upper halves: (0x12345678_00000001 + 0xFFFFFFFF_00000002) low32 = 3
    assert_eq!(
        alu3(Alu3::Addu, 0x1234_5678_0000_0001, 0xFFFF_FFFF_0000_0002),
        3
    );
    // ADD: 0x7FFFFFFF + 1 overflows signed 32 → Trap(OV), state unchanged
    alu3_trap(Alu3::Add, 0x7FFF_FFFF, 1);
    // ADD: -0x80000000 + -1 overflows
    alu3_trap(Alu3::Add, 0xFFFF_FFFF_8000_0000, NEG1);
    // ADD: -1 + -1 = -2 (no overflow) → 0xFFFF...FFFE
    assert_eq!(alu3(Alu3::Add, NEG1, NEG1), 0xFFFF_FFFF_FFFF_FFFE);
    // SUBU: 0 - 1 = 0xFFFFFFFF → sx32 = -1
    assert_eq!(alu3(Alu3::Subu, 0, 1), NEG1);
    // SUBU: 0x80000000 - 1 = 0x7FFFFFFF (positive, zero upper half)
    assert_eq!(alu3(Alu3::Subu, 0x8000_0000, 1), 0x7FFF_FFFF);
    // SUB: 10 - 3 = 7
    assert_eq!(alu3(Alu3::Sub, 10, 3), 7);
    // SUB: -0x80000000 - 1 overflows
    alu3_trap(Alu3::Sub, 0xFFFF_FFFF_8000_0000, 1);
    // SUB: 0x7FFFFFFF - (-1) overflows
    alu3_trap(Alu3::Sub, 0x7FFF_FFFF, NEG1);
}

#[test]
fn dadd_daddu_dsub_dsubu() {
    // 0x7FFFFFFF + 1 in 64 bits = 0x80000000 (no sign extension)
    assert_eq!(alu3(Alu3::Dadd, 0x7FFF_FFFF, 1), 0x8000_0000);
    assert_eq!(alu3(Alu3::Daddu, 0x7FFF_FFFF, 1), 0x8000_0000);
    // DADDU wraps: 0xFFFF...FFFF + 2 = 1
    assert_eq!(alu3(Alu3::Daddu, NEG1, 2), 1);
    // DADD: i64::MAX + 1 → Trap(OV)
    alu3_trap(Alu3::Dadd, i64::MAX as u64, 1);
    // DADDU: i64::MAX + 1 = 0x8000_0000_0000_0000 (wrap, no trap)
    assert_eq!(alu3(Alu3::Daddu, i64::MAX as u64, 1), 0x8000_0000_0000_0000);
    // DSUB: 5 - 7 = -2
    assert_eq!(alu3(Alu3::Dsub, 5, 7), (-2i64) as u64);
    // DSUB: i64::MIN - 1 → Trap(OV)
    alu3_trap(Alu3::Dsub, i64::MIN as u64, 1);
    // DSUBU: i64::MIN - 1 = i64::MAX (wrap)
    assert_eq!(alu3(Alu3::Dsubu, i64::MIN as u64, 1), i64::MAX as u64);
}

#[test]
fn logic_ops() {
    let a = 0xF0F0_F0F0_0000_FFFF;
    let b = 0x0FF0_0FF0_FFFF_0F0F;
    // AND: F0F0&0FF0=00F0, F0F0&0FF0=00F0, 0000&FFFF=0, FFFF&0F0F=0F0F
    assert_eq!(alu3(Alu3::And, a, b), 0x00F0_00F0_0000_0F0F);
    // OR: FFF0 FFF0 FFFF FFFF
    assert_eq!(alu3(Alu3::Or, a, b), 0xFFF0_FFF0_FFFF_FFFF);
    // XOR: FF00 FF00 FFFF F0F0
    assert_eq!(alu3(Alu3::Xor, a, b), 0xFF00_FF00_FFFF_F0F0);
    // NOR = !OR: 000F 000F 0000 0000
    assert_eq!(alu3(Alu3::Nor, a, b), 0x000F_000F_0000_0000);
}

#[test]
fn set_less_than() {
    // SLT signed 64: -1 < 1 → 1; SLTU: 0xFFFF... < 1 → 0
    assert_eq!(alu3(Alu3::Slt, NEG1, 1), 1);
    assert_eq!(alu3(Alu3::Sltu, NEG1, 1), 0);
    assert_eq!(alu3(Alu3::Slt, 1, NEG1), 0);
    assert_eq!(alu3(Alu3::Sltu, 1, NEG1), 1);
    // 64-bit compare: 0x1_00000000 vs 0xFFFFFFFF → not less (would be "less" on 32 bits)
    assert_eq!(alu3(Alu3::Slt, 0x1_0000_0000, 0xFFFF_FFFF), 0);
    assert_eq!(alu3(Alu3::Sltu, 0x1_0000_0000, 0xFFFF_FFFF), 0);
    assert_eq!(alu3(Alu3::Slt, 5, 5), 0);
    // SLTI: -2 < -1 → 1 (imm 0xFFFF = -1)
    assert_eq!(imm(AluImm::Slti, (-2i64) as u64, 0xFFFF), 1);
    assert_eq!(imm(AluImm::Slti, 0, 0xFFFF), 0);
    // SLTIU with negative imm: imm -1 → sext 0xFFFF_FFFF_FFFF_FFFF, compared unsigned:
    // 5 < 0xFFFF...FFFF → 1; 0xFFFF...FFFF < 0xFFFF...FFFF → 0
    assert_eq!(imm(AluImm::Sltiu, 5, 0xFFFF), 1);
    assert_eq!(imm(AluImm::Sltiu, NEG1, 0xFFFF), 0);
    // SLTIU imm 0x8000 → 0xFFFF_FFFF_FFFF_8000; 0xFFFF_FFFF_FFFF_7FFF < it → 1
    assert_eq!(imm(AluImm::Sltiu, 0xFFFF_FFFF_FFFF_7FFF, 0x8000), 1);
    // SLTIU 3 < 3 → 0; 2 < 3 → 1
    assert_eq!(imm(AluImm::Sltiu, 3, 3), 0);
    assert_eq!(imm(AluImm::Sltiu, 2, 3), 1);
}

#[test]
fn immediate_alu() {
    // ADDIU: 0x7FFFFFFF + 1 = 0x80000000 → sx32 0xFFFFFFFF_80000000
    assert_eq!(imm(AluImm::Addiu, 0x7FFF_FFFF, 1), 0xFFFF_FFFF_8000_0000);
    // ADDIU: 0 + (-16) = 0xFFFFFFF0 → sx32 = -16
    assert_eq!(imm(AluImm::Addiu, 0, 0xFFF0), (-16i64) as u64);
    // ADDI: 0x7FFFFFFF + 1 → Trap(OV)
    imm_trap(AluImm::Addi, 0x7FFF_FFFF, 1);
    // ADDI: 0x80000000(sx) + (-1) → Trap(OV)
    imm_trap(AluImm::Addi, 0xFFFF_FFFF_8000_0000, 0xFFFF);
    // ADDI: 100 + (-1) = 99
    assert_eq!(imm(AluImm::Addi, 100, 0xFFFF), 99);
    // DADDIU: 0xFFFFFFFF + 1 = 0x1_00000000 (64-bit, no sx32)
    assert_eq!(imm(AluImm::Daddiu, 0xFFFF_FFFF, 1), 0x1_0000_0000);
    // DADDIU: i64::MAX + 1 wraps to i64::MIN
    assert_eq!(imm(AluImm::Daddiu, i64::MAX as u64, 1), i64::MIN as u64);
    // DADDI: i64::MAX + 1 → Trap(OV); 0xFFFFFFFF + 1 = 0x1_00000000
    imm_trap(AluImm::Daddi, i64::MAX as u64, 1);
    assert_eq!(imm(AluImm::Daddi, 0xFFFF_FFFF, 1), 0x1_0000_0000);
    // ANDI zero-extends: NEG1 & 0x8000 = 0x8000 (not 0xFFFF...8000)
    assert_eq!(imm(AluImm::Andi, NEG1, 0x8000), 0x8000);
    // ORI: 0xFFFF_0000_0000_0000 | 0x8001 = 0xFFFF_0000_0000_8001
    assert_eq!(
        imm(AluImm::Ori, 0xFFFF_0000_0000_0000, 0x8001),
        0xFFFF_0000_0000_8001
    );
    // XORI: NEG1 ^ 0xFFFF = 0xFFFF_FFFF_FFFF_0000
    assert_eq!(imm(AluImm::Xori, NEG1, 0xFFFF), 0xFFFF_FFFF_FFFF_0000);
}

#[test]
fn lui() {
    // LUI 0x8000: 0x80000000 → sx32 = 0xFFFFFFFF_80000000
    assert_eq!(
        run1(
            Op::Lui {
                rt: V0,
                imm: 0x8000
            },
            &[(V0, 0x1234)]
        )
        .r(V0),
        0xFFFF_FFFF_8000_0000
    );
    // LUI 0x1234 → 0x12340000
    assert_eq!(
        run1(
            Op::Lui {
                rt: V0,
                imm: 0x1234
            },
            &[]
        )
        .r(V0),
        0x1234_0000
    );
}

#[test]
fn shifts_immediate() {
    let neg = 0xFFFF_FFFF_8000_0010u64; // low 32 = 0x80000010
                                        // SLL 4: 0x80000010 << 4 = 0x00000100 (32-bit) → 0x100
    assert_eq!(shift(Shift::Sll, neg, 4), 0x100);
    // SLL 31: 0x1 << 31 = 0x80000000 → sx32
    assert_eq!(shift(Shift::Sll, 1, 31), 0xFFFF_FFFF_8000_0000);
    // SLL ignores the upper half: 0x12345678_00000001 << 1 = 2
    assert_eq!(shift(Shift::Sll, 0x1234_5678_0000_0001, 1), 2);
    // SRL of a negative 64-bit value: low32 0x80000010 >> 4 = 0x08000001 (logical), sx32 = 0x08000001
    assert_eq!(shift(Shift::Srl, neg, 4), 0x0800_0001);
    // SRL 0: 0x80000010 >> 0 = 0x80000010 → sx32 0xFFFFFFFF_80000010
    assert_eq!(shift(Shift::Srl, neg, 0), 0xFFFF_FFFF_8000_0010);
    // SRA 4: 0x80000010 >>a 4 = 0xF8000001 → sx32
    assert_eq!(shift(Shift::Sra, neg, 4), 0xFFFF_FFFF_F800_0001);
    // SRA uses the low 32 bits only: 0x00000001_7FFFFFFF >>a 1 = 0x3FFFFFFF
    assert_eq!(shift(Shift::Sra, 0x0000_0001_7FFF_FFFF, 1), 0x3FFF_FFFF);
    // DSLL 4: 0x0F00_0000_0000_0001 << 4 = 0xF000_0000_0000_0010
    assert_eq!(
        shift(Shift::Dsll, 0x0F00_0000_0000_0001, 4),
        0xF000_0000_0000_0010
    );
    // DSRL 4: 0x8000_0000_0000_0000 >> 4 = 0x0800_0000_0000_0000
    assert_eq!(
        shift(Shift::Dsrl, 0x8000_0000_0000_0000, 4),
        0x0800_0000_0000_0000
    );
    // DSRA 4: 0x8000_0000_0000_0000 >>a 4 = 0xF800_0000_0000_0000
    assert_eq!(
        shift(Shift::Dsra, 0x8000_0000_0000_0000, 4),
        0xF800_0000_0000_0000
    );
    // DSLL32 sa=0: 0x1234 << 32 = 0x1234_0000_0000
    assert_eq!(shift(Shift::Dsll32, 0x1234, 0), 0x1234_0000_0000);
    // DSLL32 sa=31: 1 << 63
    assert_eq!(shift(Shift::Dsll32, 1, 31), 0x8000_0000_0000_0000);
    // DSRL32 sa=4: 0x8000_0000_0000_0000 >> 36 = 0x0800_0000
    assert_eq!(shift(Shift::Dsrl32, 0x8000_0000_0000_0000, 4), 0x0800_0000);
    // DSRA32 sa=0: 0x8000_0000_1234_5678 >>a 32 = 0xFFFF_FFFF_8000_0000
    assert_eq!(
        shift(Shift::Dsra32, 0x8000_0000_1234_5678, 0),
        0xFFFF_FFFF_8000_0000
    );
    // DSRA32 sa=31: >>a 63 of a negative = -1; of a positive = 0
    assert_eq!(shift(Shift::Dsra32, 0x8000_0000_0000_0000, 31), NEG1);
    assert_eq!(shift(Shift::Dsra32, 0x7FFF_FFFF_FFFF_FFFF, 31), 0);
}

#[test]
fn shifts_variable() {
    // SLLV amount = rs & 31: 33 & 31 = 1 → 3 << 1 = 6
    assert_eq!(shiftv(ShiftV::Sllv, 3, 33), 6);
    // SRLV: 0x80000000 >> (36 & 31 = 4) = 0x08000000
    assert_eq!(shiftv(ShiftV::Srlv, 0x8000_0000, 36), 0x0800_0000);
    // SRAV: amount 0xFFFF_FFFF_FFFF_FFE4 & 31 = 4 → 0x80000000 >>a 4 = 0xF8000000 → sx32
    assert_eq!(
        shiftv(ShiftV::Srav, 0x8000_0000, 0xFFFF_FFFF_FFFF_FFE4),
        0xFFFF_FFFF_F800_0000
    );
    // SRA vs SRAV masking: SRA sa is a 5-bit field (max 31); SRAV with rs = 32 → 32 & 31 = 0
    // → result is sx32(0x80000000) unshifted.
    assert_eq!(shiftv(ShiftV::Srav, 0x8000_0000, 32), 0xFFFF_FFFF_8000_0000);
    assert_eq!(shift(Shift::Sra, 0x8000_0000, 31), NEG1);
    // DSLLV amount = rs & 63: 65 & 63 = 1 → 1 << 1 = 2; 63 → 1 << 63
    assert_eq!(shiftv(ShiftV::Dsllv, 1, 65), 2);
    assert_eq!(shiftv(ShiftV::Dsllv, 1, 63), 0x8000_0000_0000_0000);
    // DSRLV: 0x8000_0000_0000_0000 >> 63 = 1
    assert_eq!(shiftv(ShiftV::Dsrlv, 0x8000_0000_0000_0000, 63), 1);
    // DSRAV: amount 64 & 63 = 0 → unchanged; 63 → -1
    assert_eq!(
        shiftv(ShiftV::Dsrav, 0x8000_0000_0000_0000, 64),
        0x8000_0000_0000_0000
    );
    assert_eq!(shiftv(ShiftV::Dsrav, 0x8000_0000_0000_0000, 63), NEG1);
}

#[test]
fn hi_lo_moves_and_conditional_moves() {
    let mut c = Cpu::new(&[
        Op::Mthi { rs: A0 },
        Op::Mtlo { rs: A1 },
        Op::Mfhi { rd: T0 },
        Op::Mflo { rd: T1 },
    ]);
    c.set(A0, 0x1111_2222_3333_4444)
        .set(A1, 0x5555_6666_7777_8888);
    for _ in 0..4 {
        c.ok();
    }
    assert_eq!(c.hi(), 0x1111_2222_3333_4444);
    assert_eq!(c.lo(), 0x5555_6666_7777_8888);
    assert_eq!(c.r(T0), 0x1111_2222_3333_4444);
    assert_eq!(c.r(T1), 0x5555_6666_7777_8888);

    // MOVZ: rt == 0 → rd = rs; rt != 0 → unchanged
    let movz = |rt_val| {
        run1(
            Op::Alu3 {
                op: Alu3::Movz,
                rd: V0,
                rs: A0,
                rt: A1,
            },
            &[(A0, 42), (A1, rt_val), (V0, 7)],
        )
        .r(V0)
    };
    assert_eq!(movz(0), 42);
    assert_eq!(movz(1), 7);
    // Full 64-bit test: rt = 0x1_00000000 is nonzero
    assert_eq!(movz(0x1_0000_0000), 7);
    let movn = |rt_val| {
        run1(
            Op::Alu3 {
                op: Alu3::Movn,
                rd: V0,
                rs: A0,
                rt: A1,
            },
            &[(A0, 42), (A1, rt_val), (V0, 7)],
        )
        .r(V0)
    };
    assert_eq!(movn(0), 7);
    assert_eq!(movn(0x1_0000_0000), 42);
}

fn mul(op: Mul, rd: u8, a: u64, b: u64, hi: u64, lo: u64) -> Cpu {
    let mut c = Cpu::new(&[Op::Mul {
        op,
        rd,
        rs: A0,
        rt: A1,
    }]);
    c.set(A0, a).set(A1, b);
    c.set_hilo(hi, lo);
    c.ok();
    c
}

#[test]
fn mult_multu() {
    // MULT -3 * 5 = -15 = 0xFFFFFFFF_FFFFFFF1 (64-bit product)
    // lo = sx32(0xFFFFFFF1) = -15, hi = sx32(0xFFFFFFFF) = -1, rd = lo
    let c = mul(Mul::Mult, V0, (-3i64) as u64, 5, 0, 0);
    assert_eq!(c.lo(), (-15i64) as u64);
    assert_eq!(c.hi(), NEG1);
    assert_eq!(c.r(V0), (-15i64) as u64);
    // MULTU 0xFFFFFFFD * 5 = 0x4_FFFFFFF1: lo = sx32(0xFFFFFFF1) = -15, hi = 4
    let c = mul(Mul::Multu, V0, (-3i64) as u64, 5, 0, 0);
    assert_eq!(c.lo(), (-15i64) as u64);
    assert_eq!(c.hi(), 4);
    assert_eq!(c.r(V0), (-15i64) as u64);
    // MULT 0x40000000 * 4 = 0x1_00000000: lo = 0, hi = 1
    let c = mul(Mul::Mult, V0, 0x4000_0000, 4, 0, 0);
    assert_eq!((c.lo(), c.hi(), c.r(V0)), (0, 1, 0));
    // MULT uses only the low 32 bits: 0xFFFF_FFFF_0000_0002 * 0x7_00000003 → 2 * 3 = 6
    let c = mul(Mul::Mult, V0, 0xFFFF_FFFF_0000_0002, 0x7_0000_0003, 0, 0);
    assert_eq!((c.lo(), c.hi()), (6, 0));
    // MULT 0x7FFFFFFF * 0x7FFFFFFF = 0x3FFFFFFF_00000001: lo = 1, hi = 0x3FFFFFFF
    let c = mul(Mul::Mult, V0, 0x7FFF_FFFF, 0x7FFF_FFFF, 0, 0);
    assert_eq!((c.lo(), c.hi()), (1, 0x3FFF_FFFF));
    // MULT -0x80000000 * -0x80000000 = 0x40000000_00000000: lo = 0, hi = 0x40000000
    let c = mul(
        Mul::Mult,
        V0,
        0xFFFF_FFFF_8000_0000,
        0xFFFF_FFFF_8000_0000,
        0,
        0,
    );
    assert_eq!((c.lo(), c.hi()), (0, 0x4000_0000));
    // MULTU 0xFFFFFFFF * 0xFFFFFFFF = 0xFFFFFFFE_00000001: lo = 1, hi = sx32(0xFFFFFFFE) = -2
    let c = mul(Mul::Multu, V0, NEG1, NEG1, 0, 0);
    assert_eq!((c.lo(), c.hi()), (1, (-2i64) as u64));
    // MULT with lo result having bit 31 set: 0x10000 * 0x8000 = 0x80000000 → lo = sx32 = 0xFFFFFFFF_80000000
    let c = mul(Mul::Mult, V0, 0x1_0000, 0x8000, 0, 0);
    assert_eq!((c.lo(), c.hi()), (0xFFFF_FFFF_8000_0000, 0));
    // rd == 0: hi/lo written, r0 stays 0
    let c = mul(Mul::Mult, ZERO, (-3i64) as u64, 5, 0, 0);
    assert_eq!(c.lo(), (-15i64) as u64);
    assert_eq!(c.hi(), NEG1);
    assert_eq!(c.r(ZERO), 0);
    let c = mul(Mul::Multu, ZERO, 2, 3, 0, 0);
    assert_eq!((c.lo(), c.hi(), c.r(ZERO)), (6, 0, 0));
}

#[test]
fn madd_maddu() {
    // MADD: acc = (hi32:lo32) = 0x00000001_00000005 + (2 * 3 = 6) = 0x00000001_0000000B
    let c = mul(Mul::Madd, V0, 2, 3, 1, 5);
    assert_eq!((c.hi(), c.lo(), c.r(V0)), (1, 0xB, 0xB));
    // MADD with negative product: acc 0 + (-1 * 1) = 0xFFFFFFFF_FFFFFFFF → hi = -1, lo = -1
    let c = mul(Mul::Madd, V0, NEG1, 1, 0, 0);
    assert_eq!((c.hi(), c.lo()), (NEG1, NEG1));
    // MADD uses only the low 32 bits of hi/lo: hi = 0xAAAA_AAAA_0000_0000 (low32 0),
    // lo = 0xBBBB_BBBB_0000_0001 (low32 1) → acc = 1; + 1*1 = 2
    let c = mul(
        Mul::Madd,
        V0,
        1,
        1,
        0xAAAA_AAAA_0000_0000,
        0xBBBB_BBBB_0000_0001,
    );
    assert_eq!((c.hi(), c.lo()), (0, 2));
    // Accumulation wrap: acc = 0xFFFFFFFF_FFFFFFFF + 2*1 = 0x1_00000000_00000001 → wraps to 1
    // → hi = 0, lo = 1
    let c = mul(Mul::Madd, V0, 2, 1, NEG1, NEG1);
    assert_eq!((c.hi(), c.lo(), c.r(V0)), (0, 1, 1));
    // Carry from lo into hi: acc = 0x00000000_FFFFFFFF + 1 = 0x00000001_00000000
    let c = mul(Mul::Madd, V0, 1, 1, 0, 0xFFFF_FFFF);
    assert_eq!((c.hi(), c.lo()), (1, 0));
    // MADDU: acc 0 + 0xFFFFFFFF * 2 = 0x1_FFFFFFFE → hi = 1, lo = sx32(0xFFFFFFFE) = -2
    let c = mul(Mul::Maddu, V0, NEG1, 2, 0, 0);
    assert_eq!(
        (c.hi(), c.lo(), c.r(V0)),
        (1, (-2i64) as u64, (-2i64) as u64)
    );
    // MADD (signed) same operands: -1 * 2 = -2 → hi = -1, lo = -2
    let c = mul(Mul::Madd, V0, NEG1, 2, 0, 0);
    assert_eq!((c.hi(), c.lo()), (NEG1, (-2i64) as u64));
    // MADDU accumulation wrap: acc 0xFFFFFFFF_00000000 + 0xFFFFFFFF*0xFFFFFFFF (0xFFFFFFFE_00000001)
    // = 0x1_FFFFFFFD_00000001 → wraps to 0xFFFFFFFD_00000001: hi = sx32(0xFFFFFFFD) = -3, lo = 1
    let c = mul(Mul::Maddu, ZERO, NEG1, NEG1, 0xFFFF_FFFF, 0);
    assert_eq!((c.hi(), c.lo(), c.r(ZERO)), ((-3i64) as u64, 1, 0));
}

fn div(op: Div, a: u64, b: u64) -> (u64, u64) {
    let mut c = Cpu::new(&[Op::Div { op, rs: A0, rt: A1 }]);
    c.set(A0, a).set(A1, b);
    c.ok();
    (c.lo(), c.hi())
}

#[test]
fn div_divu() {
    // 7 / 2 = 3 rem 1
    assert_eq!(div(Div::Div, 7, 2), (3, 1));
    // -7 / 2 = -3 rem -1 (truncation toward zero, remainder has dividend's sign)
    assert_eq!(div(Div::Div, (-7i64) as u64, 2), ((-3i64) as u64, NEG1));
    // 7 / -2 = -3 rem 1
    assert_eq!(div(Div::Div, 7, (-2i64) as u64), ((-3i64) as u64, 1));
    // DIV uses low 32 bits: 0x1_00000007 / 0x5_00000002 → 7 / 2
    assert_eq!(div(Div::Div, 0x1_0000_0007, 0x5_0000_0002), (3, 1));
    // INT_MIN / -1: lo = sx32(0x80000000), hi = 0
    assert_eq!(
        div(Div::Div, 0xFFFF_FFFF_8000_0000, NEG1),
        (0xFFFF_FFFF_8000_0000, 0)
    );
    // DIV by zero (UNVERIFIED): rs >= 0 → lo = -1, hi = rs; rs < 0 → lo = 1, hi = rs
    assert_eq!(div(Div::Div, 5, 0), (NEG1, 5));
    assert_eq!(div(Div::Div, 0, 0), (NEG1, 0));
    assert_eq!(div(Div::Div, (-5i64) as u64, 0), (1, (-5i64) as u64));
    // ... rs taken as low 32 bits sign-extended: 0x1_80000000 → rs32 = 0x80000000 < 0
    assert_eq!(
        div(Div::Div, 0x1_8000_0000, 0x7_0000_0000),
        (1, 0xFFFF_FFFF_8000_0000)
    );
    // DIVU 0xFFFFFFFF / 2 = 0x7FFFFFFF rem 1
    assert_eq!(div(Div::Divu, NEG1, 2), (0x7FFF_FFFF, 1));
    // DIVU 0x80000000 / 1 = 0x80000000 → lo = sx32 → 0xFFFFFFFF_80000000
    assert_eq!(div(Div::Divu, 0x8000_0000, 1), (0xFFFF_FFFF_8000_0000, 0));
    // DIVU 0xFFFFFFFF / 0x10 = 0x0FFFFFFF rem 0xF
    assert_eq!(div(Div::Divu, 0xFFFF_FFFF, 0x10), (0x0FFF_FFFF, 0xF));
    // DIVU by zero (UNVERIFIED): lo = -1, hi = sx32(rs)
    assert_eq!(
        div(Div::Divu, 0x8000_0001, 0),
        (NEG1, 0xFFFF_FFFF_8000_0001)
    );
    assert_eq!(div(Div::Divu, 3, 0), (NEG1, 3));
}

fn mem_cpu(op: Op, init: &[(u8, u64)], mem: &[(u64, u8)]) -> Cpu {
    let mut c = Cpu::new(&[op]);
    for &(r, v) in init {
        c.set(r, v);
    }
    for &(a, b) in mem {
        c.st.mem[a as usize] = b;
    }
    c
}

fn load(op: Mem, addr_base: u64, imm: i16, bytes: &[u8]) -> u64 {
    let mem: Vec<(u64, u8)> = bytes
        .iter()
        .enumerate()
        .map(|(i, &b)| (0x200 + i as u64, b))
        .collect();
    let mut c = mem_cpu(
        Op::Mem {
            op,
            rt: V0,
            base: A0,
            imm,
        },
        &[(A0, addr_base), (V0, 0x5A5A)],
        &mem,
    );
    c.ok();
    c.r(V0)
}

#[test]
fn loads() {
    // Memory at 0x200: 80 FF 34 12 F0 DE BC 9A (little-endian)
    let m = [0x80, 0xFF, 0x34, 0x12, 0xF0, 0xDE, 0xBC, 0x9A];
    // LB 0x80 → sext = -128
    assert_eq!(load(Mem::Lb, 0x200, 0, &m), 0xFFFF_FFFF_FFFF_FF80);
    // LBU 0x80 → 0x80
    assert_eq!(load(Mem::Lbu, 0x200, 0, &m), 0x80);
    // LB at 0x202 = 0x34 (positive)
    assert_eq!(load(Mem::Lb, 0x201, 1, &m), 0x34);
    // LH at 0x200 = 0xFF80 → sext
    assert_eq!(load(Mem::Lh, 0x200, 0, &m), 0xFFFF_FFFF_FFFF_FF80);
    // LHU = 0xFF80
    assert_eq!(load(Mem::Lhu, 0x200, 0, &m), 0xFF80);
    // LH at 0x202 = 0x1234 (positive)
    assert_eq!(load(Mem::Lh, 0x204, -2, &m), 0x1234);
    // LW at 0x200 = 0x1234FF80 (positive)
    assert_eq!(load(Mem::Lw, 0x200, 0, &m), 0x1234_FF80);
    // LW at 0x204 = 0x9ABCDEF0 → sext
    assert_eq!(load(Mem::Lw, 0x200, 4, &m), 0xFFFF_FFFF_9ABC_DEF0);
    // LWU at 0x204 → zext
    assert_eq!(load(Mem::Lwu, 0x200, 4, &m), 0x9ABC_DEF0);
    // LD at 0x200 = 0x9ABCDEF0_1234FF80
    assert_eq!(load(Mem::Ld, 0x200, 0, &m), 0x9ABC_DEF0_1234_FF80);
    // Effective address = low 32 bits of base + sext(imm): base 0xFFFF_FFFF_0000_0208, imm -8
    // → 0x00000200 (then wrapped into the 64 KiB model)
    assert_eq!(
        load(Mem::Ld, 0xFFFF_FFFF_0000_0208, -8, &m),
        0x9ABC_DEF0_1234_FF80
    );
    // Address 0x8001_0200 wraps to 0x200 in the 64 KiB model
    assert_eq!(load(Mem::Lw, 0x8001_0200, 0, &m), 0x1234_FF80);
}

#[test]
fn load_to_r0_is_ignored() {
    let mut c = mem_cpu(
        Op::Mem {
            op: Mem::Lw,
            rt: ZERO,
            base: A0,
            imm: 0,
        },
        &[(A0, 0x200)],
        &[(0x200, 0x11)],
    );
    c.ok();
    assert_eq!(c.r(ZERO), 0);
}

#[test]
fn stores() {
    let v = 0x8877_6655_4433_2211u64;
    let store = |op, imm: i16| {
        let mut c = mem_cpu(
            Op::Mem {
                op,
                rt: V0,
                base: A0,
                imm,
            },
            &[(A0, 0x300), (V0, v)],
            &[],
        );
        c.ok();
        c.st.mem[0x300..0x310].to_vec()
    };
    // SB at 0x301: 0x11
    let m = store(Mem::Sb, 1);
    assert_eq!(&m[0..4], &[0, 0x11, 0, 0]);
    // SH at 0x302: 11 22
    let m = store(Mem::Sh, 2);
    assert_eq!(&m[0..5], &[0, 0, 0x11, 0x22, 0]);
    // SW at 0x304: 11 22 33 44
    let m = store(Mem::Sw, 4);
    assert_eq!(&m[3..9], &[0, 0x11, 0x22, 0x33, 0x44, 0]);
    // SD at 0x308: 11 .. 88
    let m = store(Mem::Sd, 8);
    assert_eq!(&m[8..16], &[0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]);
    assert_eq!(&m[0..8], &[0; 8]);
}

#[test]
fn misaligned_accesses_trap() {
    for (op, off, code) in [
        (Mem::Lh, 1i16, TRAP_ADEL),
        (Mem::Lhu, 1, TRAP_ADEL),
        (Mem::Lw, 2, TRAP_ADEL),
        (Mem::Lwu, 1, TRAP_ADEL),
        (Mem::Ld, 4, TRAP_ADEL),
        (Mem::Sh, 1, TRAP_ADES),
        (Mem::Sw, 2, TRAP_ADES),
        (Mem::Sd, 4, TRAP_ADES),
    ] {
        trap1(
            Op::Mem {
                op,
                rt: V0,
                base: A0,
                imm: off,
            },
            &[(A0, 0x400), (V0, 0x1234)],
            code,
        );
    }
    // Byte accesses never trap.
    run1(
        Op::Mem {
            op: Mem::Lb,
            rt: V0,
            base: A0,
            imm: 1,
        },
        &[(A0, 0x400)],
    );
    run1(
        Op::Mem {
            op: Mem::Sb,
            rt: V0,
            base: A0,
            imm: 3,
        },
        &[(A0, 0x400)],
    );
    // Store trap does not write memory (trap1 checks the full state, memory included).
}

#[test]
fn r0_writes_ignored() {
    let c = run1(
        Op::Alu3 {
            op: Alu3::Addu,
            rd: ZERO,
            rs: A0,
            rt: A1,
        },
        &[(A0, 1), (A1, 2)],
    );
    assert_eq!(c.r(ZERO), 0);
    let c = run1(
        Op::Lui {
            rt: ZERO,
            imm: 0x1234,
        },
        &[],
    );
    assert_eq!(c.r(ZERO), 0);
    let c = run1(Op::Mfhi { rd: ZERO }, &[]);
    assert_eq!(c.r(ZERO), 0);
    // Reading r0 yields 0 even if the state slot were dirty.
    let mut c = Cpu::new(&[Op::Alu3 {
        op: Alu3::Or,
        rd: V0,
        rs: ZERO,
        rt: ZERO,
    }]);
    c.st.regs[0] = 0xDEAD;
    c.set(V0, 9);
    c.ok();
    assert_eq!(c.r(V0), 0);
}

#[test]
fn syscall_break_sync() {
    trap1(Op::Syscall { code: 0 }, &[], TRAP_SYSCALL);
    trap1(Op::Syscall { code: 0x123 }, &[], TRAP_SYSCALL);
    trap1(Op::Break { code: 7 }, &[], TRAP_BREAK);
    // SYNC / SYNC.P = no-op
    let c = run1(Op::Sync { stype: 0 }, &[(V0, 3)]);
    assert_eq!(c.r(V0), 3);
    run1(Op::Sync { stype: 0x10 }, &[]);
}

#[test]
fn trap_instructions() {
    let tr = |op: TrapR, a: u64, b: u64| -> bool {
        let mut c = Cpu::new(&[Op::TrapR {
            op,
            rs: A0,
            rt: A1,
            code: 0,
        }]);
        c.set(A0, a).set(A1, b);
        let before = c.st.clone();
        match c.step() {
            pc_port_core::StepResult::Trap(code) => {
                assert_eq!(code, TRAP_TR);
                assert_eq!(c.st, before);
                true
            }
            pc_port_core::StepResult::Continue => false,
            r => panic!("{r:?}"),
        }
    };
    // Signed 64-bit: -1 >= 1 false; unsigned: 0xFFFF... >= 1 true
    assert!(!tr(TrapR::Tge, NEG1, 1));
    assert!(tr(TrapR::Tgeu, NEG1, 1));
    assert!(tr(TrapR::Tge, 5, 5));
    assert!(tr(TrapR::Tlt, NEG1, 1));
    assert!(!tr(TrapR::Tltu, NEG1, 1));
    assert!(!tr(TrapR::Tlt, 5, 5));
    assert!(tr(TrapR::Teq, 5, 5));
    // 64-bit: 0x1_00000005 != 5
    assert!(!tr(TrapR::Teq, 0x1_0000_0005, 5));
    assert!(tr(TrapR::Tne, 0x1_0000_0005, 5));
    assert!(!tr(TrapR::Tne, 5, 5));

    let ti = |op: TrapI, a: u64, imm: i16| -> bool {
        let mut c = Cpu::new(&[Op::TrapI { op, rs: A0, imm }]);
        c.set(A0, a);
        let before = c.st.clone();
        match c.step() {
            pc_port_core::StepResult::Trap(code) => {
                assert_eq!(code, TRAP_TR);
                assert_eq!(c.st, before);
                true
            }
            pc_port_core::StepResult::Continue => false,
            r => panic!("{r:?}"),
        }
    };
    // imm -1 → 0xFFFF...FFFF
    assert!(ti(TrapI::Tgei, 0, -1)); // 0 >= -1
    assert!(!ti(TrapI::Tgeiu, 0, -1)); // 0 >=u 0xFFFF... false
    assert!(!ti(TrapI::Tlti, 0, -1));
    assert!(ti(TrapI::Tltiu, 0, -1)); // 0 <u 0xFFFF... true
    assert!(ti(TrapI::Teqi, NEG1, -1));
    assert!(!ti(TrapI::Teqi, 0xFFFF_FFFF, -1)); // 64-bit compare
    assert!(ti(TrapI::Tnei, 0xFFFF_FFFF, -1));
    assert!(!ti(TrapI::Tnei, 3, 3));
}

#[test]
fn reserved_traps_ri() {
    for w in [
        0x0000_0005u32,
        0x4800_0000, // COP2 (VU0 macro, not yet implemented)
        0x4002_C001, // COP0 MFC0-form with low bits (debug registers, not implemented)
        0x4600_0008, // COP1 fmt S funct 0x08
        0x4620_0000, // COP1 fmt D
        0x7000_0005,
    ] {
        trap1(Op::Reserved(w), &[], TRAP_RI);
    }
}

fn mem_op(op: Mem, rt: u8, imm: i16) -> Op {
    Op::Mem {
        op,
        rt,
        base: A0,
        imm,
    }
}

/// The standard little-endian idiom `lwl rt, 3(a); lwr rt, 0(a)` loads the
/// 4 bytes at any (unaligned) address `a`; `swl/swr` store them. Checked
/// against plain byte arithmetic for every offset 0..=3, independent of the
/// merge formulas in the interpreter and the lifter.
#[test]
fn unaligned_word_idioms() {
    let bytes: Vec<u8> = (0x11..=0x1A).collect(); // at 0x100..=0x109
    for off in 0..4u64 {
        let a = 0x100 + off;
        let want = u32::from_le_bytes(bytes[off as usize..off as usize + 4].try_into().unwrap());
        let mut c = Cpu::new(&[mem_op(Mem::Lwl, T0, 3), mem_op(Mem::Lwr, T0, 0)]);
        c.st.mem[0x100..0x10A].copy_from_slice(&bytes);
        c.set(A0, a).set(T0, 0xDEAD_BEEF_CAFE_F00D);
        c.ok();
        c.ok();
        assert_eq!(c.r(T0), want as i32 as i64 as u64, "load at {a:#x}");

        let mut c = Cpu::new(&[mem_op(Mem::Swl, T0, 3), mem_op(Mem::Swr, T0, 0)]);
        c.set(A0, a).set(T0, 0xFFFF_FFFF_A1B2_C3D4);
        c.ok();
        c.ok();
        let mut expect = [0u8; 12];
        expect[off as usize..off as usize + 4].copy_from_slice(&0xA1B2_C3D4u32.to_le_bytes());
        assert_eq!(&c.st.mem[0x100..0x10C], &expect[..], "store at {a:#x}");
    }
}

/// Single-instruction cases written out by hand (word at 0x200 = 0x44332211).
#[test]
fn lwl_lwr_swl_swr_single() {
    let run = |op: Mem, ea_off: i16, rt_val: u64| {
        let mut c = Cpu::new(&[mem_op(op, T0, ea_off)]);
        c.st.mem[0x200..0x204].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
        c.set(A0, 0x200).set(T0, rt_val);
        c.ok();
        (
            c.r(T0),
            u32::from_le_bytes(c.st.mem[0x200..0x204].try_into().unwrap()),
        )
    };
    let r = 0x1234_5678_8899_AABB;
    // LWL at byte 1: bytes 1..=0 (0x22,0x11) -> top half; low half of rt kept.
    assert_eq!(run(Mem::Lwl, 1, r).0, 0x2211_AABB);
    // LWL at byte 3: whole word, sign-extended.
    assert_eq!(run(Mem::Lwl, 3, r).0, 0x4433_2211);
    // LWR at byte 2: bytes 2..=3 (0x33,0x44) -> low half; rt bits 63..16 kept.
    assert_eq!(run(Mem::Lwr, 2, r).0, 0x1234_5678_8899_4433);
    // LWR at byte 0: whole word, sign-extended (upper half replaced).
    assert_eq!(run(Mem::Lwr, 0, r).0, 0x4433_2211);
    // SWL at byte 1: rt's top 2 bytes (0x88,0x99) -> bytes 0..=1.
    assert_eq!(run(Mem::Swl, 1, r).1, 0x4433_8899);
    // SWR at byte 2: rt's low 2 bytes (0xBB,0xAA) -> bytes 2..=3.
    assert_eq!(run(Mem::Swr, 2, r).1, 0xAABB_2211);
}

/// 64-bit idiom: `ldl rt, 7(a); ldr rt, 0(a)` loads the 8 bytes at any
/// address `a`; `sdl/sdr` store them. Checked against byte arithmetic for
/// every offset 0..=7, plus hand-computed single-instruction cases.
#[test]
fn unaligned_doubleword_idioms() {
    let bytes: Vec<u8> = (0x11..=0x28).collect(); // at 0x100..
    for off in 0..8u64 {
        let a = 0x100 + off;
        let o = off as usize;
        let want = u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
        let mut c = Cpu::new(&[mem_op(Mem::Ldl, T0, 7), mem_op(Mem::Ldr, T0, 0)]);
        c.st.mem[0x100..0x100 + bytes.len()].copy_from_slice(&bytes);
        c.set(A0, a).set(T0, 0xDEAD_BEEF_CAFE_F00D);
        c.ok();
        c.ok();
        assert_eq!(c.r(T0), want, "load at {a:#x}");

        let v = 0x0102_0304_0506_0708u64;
        let mut c = Cpu::new(&[mem_op(Mem::Sdl, T0, 7), mem_op(Mem::Sdr, T0, 0)]);
        c.set(A0, a).set(T0, v);
        c.ok();
        c.ok();
        let mut expect = [0u8; 24];
        expect[o..o + 8].copy_from_slice(&v.to_le_bytes());
        assert_eq!(&c.st.mem[0x100..0x118], &expect[..], "store at {a:#x}");
    }
    // Single instructions on the doubleword 0x8877665544332211 at 0x200.
    let run = |op: Mem, ea_off: i16, rt_val: u64| {
        let mut c = Cpu::new(&[mem_op(op, T0, ea_off)]);
        c.st.mem[0x200..0x208].copy_from_slice(&0x8877_6655_4433_2211u64.to_le_bytes());
        c.set(A0, 0x200).set(T0, rt_val);
        c.ok();
        (
            c.r(T0),
            u64::from_le_bytes(c.st.mem[0x200..0x208].try_into().unwrap()),
        )
    };
    let r = 0xAAAA_BBBB_CCCC_DDDD;
    // LDL at byte 2: bytes 2..=0 → top 3 bytes of rt; low 5 bytes kept.
    assert_eq!(run(Mem::Ldl, 2, r).0, 0x3322_11BB_CCCC_DDDD);
    // LDR at byte 5: bytes 5..=7 → low 3 bytes of rt; high 5 bytes kept.
    assert_eq!(run(Mem::Ldr, 5, r).0, 0xAAAA_BBBB_CC88_7766);
    // SDL at byte 1: rt's top 2 bytes → bytes 0..=1.
    assert_eq!(run(Mem::Sdl, 1, r).1, 0x8877_6655_4433_AAAA);
    // SDR at byte 6: rt's low 2 bytes → bytes 6..=7.
    assert_eq!(run(Mem::Sdr, 6, r).1, 0xDDDD_6655_4433_2211);
}

/// LQ/SQ: 16 bytes at `(base + imm) & !15` (the low 4 bits are ignored, no
/// trap); the upper half lives in `r{n}h`. Ordinary instructions leave the
/// upper half unchanged.
#[test]
fn lq_sq_128_bit() {
    use pc_port_arch_mips::gpr_hi;
    let bytes: Vec<u8> = (0x40..0x50).collect(); // 16 bytes at 0x110
    let mut c = Cpu::new(&[
        mem_op(Mem::Lq, T0, 0xF), // a0 = 0x110 → 0x11F & !15 = 0x110
        Op::Alu3 {
            op: Alu3::Addu,
            rd: T0,
            rs: T0,
            rt: ZERO,
        },
        Op::Mem {
            op: Mem::Sq,
            rt: T0,
            base: A0,
            imm: 0x23, // 0x133 & !15 = 0x130
        },
        Op::Mem {
            op: Mem::Sq,
            rt: ZERO,
            base: A0,
            imm: 0x10, // r0 stores 16 zero bytes at 0x120
        },
    ]);
    c.st.mem[0x110..0x120].copy_from_slice(&bytes);
    c.st.mem[0x120..0x130].fill(0xEE);
    c.set(A0, 0x110);
    c.ok();
    let lo = u64::from_le_bytes(bytes[..8].try_into().unwrap());
    let hi = u64::from_le_bytes(bytes[8..].try_into().unwrap());
    assert_eq!(c.r(T0), lo);
    assert_eq!(c.st.regs[gpr_hi(T0).0 as usize], hi);
    c.ok(); // addu: rewrites the low half (sx32), upper half unchanged
    assert_eq!(c.r(T0), lo as u32 as i32 as i64 as u64);
    assert_eq!(c.st.regs[gpr_hi(T0).0 as usize], hi);
    c.ok();
    let mut want = (lo as u32 as i32 as i64 as u64).to_le_bytes().to_vec();
    want.extend_from_slice(&hi.to_le_bytes());
    assert_eq!(&c.st.mem[0x130..0x140], &want[..]);
    c.ok();
    assert_eq!(&c.st.mem[0x120..0x130], &[0u8; 16]);
}

/// MTC0 stores the low 32 bits of rt; MFC0 sign-extends the 32-bit COP0
/// register into rt (D31). Count (9) reads the instruction clock including
/// the MFC0 itself, `clk + 1` (D106); MTC0 Count only writes the storage.
#[test]
fn mfc0_mtc0_status_and_count() {
    use pc_port_arch_mips::{cop0, COP0_COUNT, COP0_STATUS};
    let mut c = Cpu::new(&[
        Op::Mtc0 {
            rt: A0,
            rd: COP0_STATUS,
        },
        Op::Mfc0 {
            rt: V0,
            rd: COP0_STATUS,
        },
        Op::Mfc0 {
            rt: T0,
            rd: COP0_COUNT,
        },
        Op::Mfc0 {
            rt: ZERO,
            rd: COP0_STATUS,
        },
        Op::Mtc0 {
            rt: ZERO,
            rd: COP0_COUNT,
        },
    ]);
    c.set(A0, 0x1234_5678_8000_0401); // only the low word reaches Status
    c.st.regs[cop0(COP0_COUNT).0 as usize] = 5; // ignored by MFC0
    c.ok();
    assert_eq!(c.st.regs[cop0(COP0_STATUS).0 as usize], 0x8000_0401);
    c.ok();
    assert_eq!(c.r(V0), 0xFFFF_FFFF_8000_0401); // sign-extended
    c.st.regs[pc_port_arch_mips::CLK.0 as usize] = 0x1_7FFF_FFFE;
    c.ok();
    assert_eq!(c.r(T0), 0x7FFF_FFFF); // low word of clk + 1, positive
    c.ok();
    assert_eq!(c.r(ZERO), 0);
    c.ok();
    assert_eq!(c.st.regs[cop0(COP0_COUNT).0 as usize], 0);
}

/// ERET (D102): with Status.ERL it jumps to ErrorEPC and clears ERL, else to
/// EPC and clears EXL; no delay slot (npc = target + 4, ds = 0). The word
/// decodes, encodes and disassembles.
#[test]
fn eret_returns_through_error_epc_or_epc() {
    use pc_port_arch_mips::isa::{decode, disasm, encode, ERET_WORD};
    use pc_port_arch_mips::{cop0, COP0_STATUS, DS, NPC, PC};
    assert_eq!(decode(ERET_WORD), Op::Eret);
    assert_eq!(encode(&Op::Eret), ERET_WORD);
    assert_eq!(disasm(&Op::Eret, 0), "eret");
    let st = |c: &Cpu| c.st.regs[cop0(COP0_STATUS).0 as usize];
    for (status, want_pc, want_status) in [
        (0x7u64, 0x0010_2000u64, 0x3u64),
        (0x3, 0x0010_1000, 0x1),
        (0x0, 0x0010_1000, 0x0),
    ] {
        let mut c = Cpu::new(&[Op::Eret]);
        c.st.regs[cop0(COP0_STATUS).0 as usize] = status;
        c.st.regs[cop0(14).0 as usize] = 0x0010_1000;
        c.st.regs[cop0(30).0 as usize] = 0x0010_2000;
        c.ok();
        assert_eq!(c.st.reg(PC), want_pc, "status {status:#x}");
        assert_eq!(c.st.reg(NPC), want_pc + 4);
        assert_eq!(c.st.reg(DS), 0);
        assert_eq!(st(&c), want_status, "status {status:#x}");
    }
}

/// LWC1/SWC1 move raw 32-bit patterns between memory and the FPU registers
/// (alignment-checked like LW/SW); MTC1 keeps rt's low word, MFC1 sign-extends
/// (D34: no float semantics on moves).
#[test]
fn fpu_moves_are_bit_exact() {
    use pc_port_arch_mips::fpr;
    let mut c = Cpu::new(&[
        mem_op(Mem::Lwc1, 3, 0x10), // f3 = mem[a0 + 0x10]
        mem_op(Mem::Swc1, 3, 0x20), // mem[a0 + 0x20] = f3
        Op::Mfc1 { rt: V0, fs: 3 },
        Op::Mtc1 { rt: A1, fs: 7 },
        mem_op(Mem::Lwc1, 1, 0x12), // misaligned → AdEL
    ]);
    c.set(A0, 0x100).set(A1, 0x1234_5678_0000_0001);
    // A signalling-NaN-like pattern must survive untouched.
    c.st.mem[0x110..0x114].copy_from_slice(&0xFF80_0001u32.to_le_bytes());
    c.ok();
    assert_eq!(c.st.regs[fpr(3).0 as usize], 0xFF80_0001);
    c.ok();
    assert_eq!(&c.st.mem[0x120..0x124], &0xFF80_0001u32.to_le_bytes());
    c.ok();
    assert_eq!(c.r(V0), 0xFFFF_FFFF_FF80_0001);
    c.ok();
    assert_eq!(c.st.regs[fpr(7).0 as usize], 1);
    c.traps(TRAP_ADEL);
}

/// LQC2/SQC2 move 16 bytes (address & !15) to/from a VU0 register; QMTC2 /
/// QMFC2 move all 128 GPR bits; vf0 reads (0, 0, 0, 1.0) and ignores writes (D35).
#[test]
fn vu0_moves_and_constant_vf0() {
    use pc_port_arch_mips::{gpr_hi, vf_hi, vf_lo};
    let bytes: Vec<u8> = (0x60..0x70).collect();
    let mut c = Cpu::new(&[
        mem_op(Mem::Lqc2, 1, 0x7), // vf1 = mem[0x100] (0x107 & !15)
        Op::Qmfc2 {
            rt: T0,
            fd: 1,
            il: false,
        },
        Op::Qmtc2 {
            rt: T0,
            fd: 2,
            il: true,
        },
        mem_op(Mem::Sqc2, 0, 0x20), // mem[0x120] = vf0 = (0, 0, 0, 1.0)
        mem_op(Mem::Lqc2, 0, 0x0),  // write to vf0: ignored
        Op::Qmfc2 {
            rt: T1,
            fd: 0,
            il: false,
        },
    ]);
    c.st.mem[0x100..0x110].copy_from_slice(&bytes);
    c.set(A0, 0x100);
    let lo = u64::from_le_bytes(bytes[..8].try_into().unwrap());
    let hi = u64::from_le_bytes(bytes[8..].try_into().unwrap());
    c.ok();
    assert_eq!(c.st.regs[vf_lo(1).0 as usize], lo);
    assert_eq!(c.st.regs[vf_hi(1).0 as usize], hi);
    c.ok();
    assert_eq!((c.r(T0), c.st.regs[gpr_hi(T0).0 as usize]), (lo, hi));
    c.ok();
    assert_eq!(c.st.regs[vf_hi(2).0 as usize], hi);
    c.ok();
    let mut want = [0u8; 16];
    want[12..].copy_from_slice(&1.0f32.to_le_bytes());
    assert_eq!(&c.st.mem[0x120..0x130], &want);
    c.ok();
    c.ok();
    assert_eq!(c.r(T1), 0);
    assert_eq!(c.st.regs[gpr_hi(T1).0 as usize], 0x3F80_0000_0000_0000);
}

/// PMFHL.LW/UW/LH pack words/halfwords of LO, HI, LO1, HI1 into a 128-bit
/// GPR; PMTHL.LW writes the low words back and keeps the upper words (D36).
/// Expected values written out by hand.
#[test]
fn pmfhl_and_pmthl() {
    use pc_port_arch_mips::{gpr_hi, HI1, LO1};
    let run = |fmt: u8| {
        let mut c = Cpu::new(&[Op::Pmfhl { rd: T0, fmt }]);
        c.set_hilo(0x1111_2222_3333_4444, 0x5555_6666_7777_8888); // hi, lo
        c.st.regs[HI1.0 as usize] = 0x9999_AAAA_BBBB_CCCC;
        c.st.regs[LO1.0 as usize] = 0xDDDD_EEEE_FFFF_0000;
        c.ok();
        (c.r(T0), c.st.regs[gpr_hi(T0).0 as usize])
    };
    // LW: {lo.w0, hi.w0} {lo1.w0, hi1.w0}
    assert_eq!(run(0), (0x3333_4444_7777_8888, 0xBBBB_CCCC_FFFF_0000));
    // UW: {lo.w1, hi.w1} {lo1.w1, hi1.w1}
    assert_eq!(run(1), (0x1111_2222_5555_6666, 0x9999_AAAA_DDDD_EEEE));
    // LH: {lo.h0, lo.h2, hi.h0, hi.h2} {lo1.h0, lo1.h2, hi1.h0, hi1.h2}
    assert_eq!(run(3), (0x2222_4444_6666_8888, 0xAAAA_CCCC_EEEE_0000));

    let mut c = Cpu::new(&[
        Op::Pmthl { rs: T0 },
        Op::Mfhi1 { rd: V0 },
        Op::Mflo1 { rd: A1 },
    ]);
    c.set(T0, 0x0102_0304_0506_0708);
    c.st.regs[gpr_hi(T0).0 as usize] = 0x0A0B_0C0D_0E0F_1011;
    c.set_hilo(0xFFFF_FFFF_FFFF_FFFF, 0xEEEE_EEEE_EEEE_EEEE);
    c.st.regs[HI1.0 as usize] = 0xCCCC_CCCC_CCCC_CCCC;
    c.st.regs[LO1.0 as usize] = 0xDDDD_DDDD_DDDD_DDDD;
    c.ok();
    assert_eq!(c.lo(), 0xEEEE_EEEE_0506_0708);
    assert_eq!(c.hi(), 0xFFFF_FFFF_0102_0304);
    c.ok();
    assert_eq!(c.r(V0), 0xCCCC_CCCC_0A0B_0C0D);
    c.ok();
    assert_eq!(c.r(A1), 0xDDDD_DDDD_0E0F_1011);
}

// ------------------------------------------------------------------ FPU

mod fpu_sem {
    use super::*;
    use pc_port_arch_mips::{fpr, FACC, FCR31};

    const NOP: Op = Op::Shift {
        op: Shift::Sll,
        rd: 0,
        rt: 0,
        sa: 0,
    };
    fn addiu(rt: u8, rs: u8, imm: i16) -> Op {
        Op::AluImm {
            op: AluImm::Addiu,
            rt,
            rs,
            imm: imm as u16,
        }
    }
    const ONE: u32 = 0x3F80_0000;
    const C_BIT: u64 = 1 << 23;

    fn f(c: &Cpu, i: u8) -> u32 {
        c.st.regs[fpr(i).0 as usize] as u32
    }
    fn setf(c: &mut Cpu, i: u8, v: u32) {
        c.st.regs[fpr(i).0 as usize] = v as u64;
    }
    fn fop(op: Fpu, fd: u8, fs: u8, ft: u8) -> Op {
        fpu_op(op, fd, fs, ft)
    }

    #[test]
    fn add_sub_mul_div_known_values() {
        // 1.5 = 0x3FC00000, 2.25 = 0x40100000, 3.75 = 0x40700000.
        let mut c = Cpu::new(&[
            fop(Fpu::Add, 3, 1, 2),
            fop(Fpu::Sub, 4, 2, 1), // 2.25 - 1.5 = 0.75 = 0x3F400000
            fop(Fpu::Mul, 5, 1, 2), // 3.375 = 0x40580000
            fop(Fpu::Div, 6, 2, 1), // 2.25 / 1.5 = 1.5
        ]);
        setf(&mut c, 1, 0x3FC0_0000);
        setf(&mut c, 2, 0x4010_0000);
        for _ in 0..4 {
            c.ok();
        }
        assert_eq!(f(&c, 3), 0x4070_0000);
        assert_eq!(f(&c, 4), 0x3F40_0000);
        assert_eq!(f(&c, 5), 0x4058_0000);
        assert_eq!(f(&c, 6), 0x3FC0_0000);
    }

    #[test]
    fn abs_mov_neg_are_bit_ops() {
        let mut c = Cpu::new(&[
            fop(Fpu::Abs, 2, 1, 0),
            fop(Fpu::Neg, 3, 1, 0),
            fop(Fpu::Mov, 4, 1, 0),
        ]);
        setf(&mut c, 1, 0xFF80_0001); // NaN-like pattern: only the sign changes
        for _ in 0..3 {
            c.ok();
        }
        assert_eq!(f(&c, 2), 0x7F80_0001);
        assert_eq!(f(&c, 3), 0x7F80_0001);
        assert_eq!(f(&c, 4), 0xFF80_0001);
    }

    #[test]
    fn sqrt_reads_ft_and_rsqrt() {
        // sqrt(4.0) = 2.0 from ft (f2); fs (f1 = 9.0) is ignored.
        let mut c = Cpu::new(&[
            fop(Fpu::Sqrt, 3, 0, 2),
            fop(Fpu::Rsqrt, 4, 1, 2), // 9.0 / sqrt(4.0) = 4.5 = 0x40900000
        ]);
        setf(&mut c, 1, 0x4110_0000);
        setf(&mut c, 2, 0x4080_0000);
        c.ok();
        c.ok();
        assert_eq!(f(&c, 3), 0x4000_0000);
        assert_eq!(f(&c, 4), 0x4090_0000);
    }

    #[test]
    fn cvt_w_s_truncates_toward_zero_and_cvt_s_w() {
        let mut c = Cpu::new(&[fop(Fpu::CvtWS, 3, 1, 0), fop(Fpu::CvtSW, 4, 2, 0)]);
        setf(&mut c, 1, 0xC020_0000); // -2.5
        setf(&mut c, 2, 3); // integer 3
        c.ok();
        c.ok();
        assert_eq!(f(&c, 3), (-2i32) as u32);
        assert_eq!(f(&c, 4), 0x4040_0000); // 3.0
    }

    /// Real-PS2 values (ps2autotests cpu/ee_fpu/muldiv, D93): an overflowing
    /// product is the MADD/MSUB result itself; the accumulator is ignored.
    #[test]
    fn madd_msub_overflowing_product_wins() {
        let mut c = Cpu::new(&[
            fop(Fpu::Madd, 6, 1, 1),  // -max + (max·max = +max) -> +max
            fop(Fpu::Msub, 7, 1, 1),  // -max - (+max) -> -max
            fop(Fpu::Madda, 0, 1, 2), // ACC = -max + (max·-max = -max) -> -max
            fop(Fpu::Msuba, 0, 3, 3), // ACC = -max - (2^128·2^128) -> -max
        ]);
        setf(&mut c, 1, 0x7FFF_FFFF);
        setf(&mut c, 2, 0xFFFF_FFFF);
        setf(&mut c, 3, 0x7F80_0000);
        c.st.regs[FACC.0 as usize] = 0xFFFF_FFFF;
        c.ok();
        assert_eq!(f(&c, 6), 0x7FFF_FFFF);
        c.ok();
        assert_eq!(f(&c, 7), 0xFFFF_FFFF);
        c.st.regs[FACC.0 as usize] = 0x7FFF_FFFF;
        c.ok();
        assert_eq!(c.st.reg(FACC) as u32, 0xFFFF_FFFF);
        c.st.regs[FACC.0 as usize] = 0x7F80_0000;
        c.ok();
        assert_eq!(c.st.reg(FACC) as u32, 0xFFFF_FFFF);
    }

    #[test]
    fn accumulator_ops() {
        // ACC = 1.0 * 2.0 (mula) = 2.0; madda +1.5*2.25 (3.375) = 5.375;
        // madd f6 = ACC + 1.0*1.0 = 6.375; msub f7 = ACC - 1.0*1.0 = 4.375;
        // msuba ACC = 5.375 - 1.0*1.0 = 4.375; adda/suba overwrite ACC.
        let mut c = Cpu::new(&[
            fop(Fpu::Mula, 0, 1, 2),
            fop(Fpu::Madda, 0, 3, 4),
            fop(Fpu::Madd, 6, 1, 1),
            fop(Fpu::Msub, 7, 1, 1),
            fop(Fpu::Msuba, 0, 1, 1),
            fop(Fpu::Adda, 0, 1, 1),
            fop(Fpu::Suba, 0, 2, 1),
        ]);
        setf(&mut c, 1, ONE);
        setf(&mut c, 2, 0x4000_0000);
        setf(&mut c, 3, 0x3FC0_0000);
        setf(&mut c, 4, 0x4010_0000);
        let acc = |c: &Cpu| c.st.reg(FACC) as u32;
        c.ok();
        assert_eq!(acc(&c), 0x4000_0000);
        c.ok();
        assert_eq!(acc(&c), 0x40AC_0000); // 5.375
        c.ok();
        assert_eq!(f(&c, 6), 0x40CC_0000); // 6.375
        c.ok();
        assert_eq!(f(&c, 7), 0x408C_0000); // 4.375
        assert_eq!(acc(&c), 0x40AC_0000, "madd/msub leave ACC alone");
        c.ok();
        assert_eq!(acc(&c), 0x408C_0000);
        c.ok();
        assert_eq!(acc(&c), 0x4000_0000); // 1.0 + 1.0
        c.ok();
        assert_eq!(acc(&c), 0x3F80_0000); // 2.0 - 1.0
    }

    #[test]
    fn max_min() {
        let mut c = Cpu::new(&[fop(Fpu::Max, 3, 1, 2), fop(Fpu::Min, 4, 1, 2)]);
        setf(&mut c, 1, ONE);
        setf(&mut c, 2, 0xC000_0000); // -2.0
        c.ok();
        c.ok();
        assert_eq!(f(&c, 3), ONE);
        assert_eq!(f(&c, 4), 0xC000_0000);
    }

    #[test]
    fn compares_set_only_the_c_bit() {
        let mut c = Cpu::new(&[
            fop(Fpu::CEq, 0, 1, 1),
            Op::Cfc1 { rt: V0, fs: 31 },
            fop(Fpu::CLt, 0, 1, 2), // 1.0 < 2.0 -> 1
            Op::Cfc1 { rt: 3, fs: 31 },
            fop(Fpu::CLe, 0, 2, 1), // 2.0 <= 1.0 -> 0
            Op::Cfc1 { rt: 6, fs: 31 },
            fop(Fpu::CF, 0, 1, 1), // always 0
            fop(Fpu::CEq, 0, 1, 2),
            Op::Cfc1 { rt: 7, fs: 31 },
        ]);
        setf(&mut c, 1, ONE);
        setf(&mut c, 2, 0x4000_0000);
        // Flag bits (readable) plus junk that CFC1 masks off (D93: reads are
        // `fcr31 & 0x0083C078 | 0x01000001`).
        c.st.regs[FCR31.0 as usize] = 0x0001_4F88;
        c.ok();
        c.ok();
        assert_eq!(c.r(V0), 0x0181_4009, "c.eq.s sets C, keeps other bits");
        c.ok();
        c.ok();
        assert_eq!(c.r(3), 0x0181_4009);
        c.ok();
        c.ok();
        assert_eq!(c.r(6), 0x0101_4009, "c.le.s false clears C");
        c.ok();
        c.ok();
        c.ok();
        assert_eq!(c.r(7), 0x0101_4009);
        assert_eq!(
            c.st.regs[FCR31.0 as usize], 0x0001_4F88,
            "unreadable bits are kept"
        );
    }

    #[test]
    fn cfc1_ctc1() {
        let mut c = Cpu::new(&[
            Op::Ctc1 { rt: A0, fs: 31 },
            Op::Cfc1 { rt: V0, fs: 31 },
            Op::Ctc1 { rt: A0, fs: 5 }, // ignored (fs < 16)
            Op::Cfc1 { rt: 3, fs: 5 },  // fs 0..15 read FCR0
            Op::Cfc1 { rt: A1, fs: 0 }, // FCR0 constant
            Op::Ctc1 { rt: 7, fs: 20 }, // fs 16..31 = FCR31
            Op::Cfc1 { rt: 6, fs: 17 },
        ]);
        // Real-PS2 values (ps2autotests cpu/ee_fpu/fcr + transfer, D93).
        c.set(A0, 0xFFFF_FFFF_FFFF_FFFF);
        c.set(7, 0x0000_007C);
        c.set(3, 99);
        for _ in 0..5 {
            c.ok();
        }
        assert_eq!(c.st.regs[FCR31.0 as usize], 0xFFFF_FFFF);
        assert_eq!(
            c.r(V0),
            0x0183_C079,
            "cfc1 masks: & 0x0083C078 | 0x01000001"
        );
        assert_eq!(c.r(3), 0x2E30);
        assert_eq!(c.r(A1), 0x2E30);
        c.ok();
        c.ok();
        assert_eq!(c.r(6), 0x0100_0079);
    }

    /// `bc1x` at 0x1000 (off 3 -> 0x1010) with the C bit preset; the slot does
    /// `addiu a0, a0, 1`. Returns (taken, slot executed).
    fn bc1(op: Bc1, c_bit: bool) -> (bool, bool) {
        let mut c = Cpu::new(&[Op::Bc1 { op, off: 3 }, addiu(A0, A0, 1), NOP, NOP, NOP]);
        c.st.regs[FCR31.0 as usize] = if c_bit { C_BIT } else { 0 };
        c.ok();
        let taken = c.npc() == 0x1010;
        if c.pc() == 0x1008 {
            // Nullified: slot skipped, ds = 0.
            assert_eq!(c.ds(), 0);
            return (false, false);
        }
        assert_eq!(c.pc(), 0x1004);
        c.ok();
        (taken, c.r(A0) == 1)
    }

    #[test]
    fn bc1_branches_and_likely_nullification() {
        assert_eq!(bc1(Bc1::T, true), (true, true));
        assert_eq!(bc1(Bc1::T, false), (false, true));
        assert_eq!(bc1(Bc1::F, false), (true, true));
        assert_eq!(bc1(Bc1::F, true), (false, true));
        assert_eq!(bc1(Bc1::Tl, true), (true, true));
        assert_eq!(bc1(Bc1::Tl, false), (false, false), "bc1tl nullifies");
        assert_eq!(bc1(Bc1::Fl, false), (true, true));
        assert_eq!(bc1(Bc1::Fl, true), (false, false), "bc1fl nullifies");
    }

    #[test]
    fn c_lt_then_bc1t() {
        for (a, b, taken) in [(ONE, 0x4000_0000u32, true), (0x4000_0000, ONE, false)] {
            let mut c = Cpu::new(&[
                fop(Fpu::CLt, 0, 1, 2),
                Op::Bc1 { op: Bc1::T, off: 3 },
                NOP,
                NOP,
                NOP,
            ]);
            setf(&mut c, 1, a);
            setf(&mut c, 2, b);
            c.ok();
            c.ok();
            assert_eq!(c.npc() == 0x1014, taken);
        }
    }
}

// ------------------------------------------------------------------ VU0 macro

mod vu_sem {
    use super::*;
    use pc_port_arch_mips::{vf_hi, vf_lo, VACC_HI, VACC_LO, VU0_I, VU0_Q};

    const XYZW: u8 = 0b1111;
    const XYZ: u8 = VU_DEST_XYZ;

    // Float bit patterns used below (sign | biased exp << 23 | mantissa):
    // 0.5 = 0x3F000000, 1.0 = 0x3F800000, 1.5 = 0x3FC00000, 2.0 = 0x40000000,
    // 3.0 = 0x40400000, 4.0 = 0x40800000, 5.0 = 0x40A00000, 6.0 = 0x40C00000,
    // 7.0 = 0x40E00000, 8.0 = 0x41000000.
    const ONE: u32 = 0x3F80_0000;
    const TWO: u32 = 0x4000_0000;
    const THREE: u32 = 0x4040_0000;
    const FOUR: u32 = 0x4080_0000;
    const FIVE: u32 = 0x40A0_0000;
    const SIX: u32 = 0x40C0_0000;
    const SEVEN: u32 = 0x40E0_0000;
    const EIGHT: u32 = 0x4100_0000;

    fn setv(c: &mut Cpu, i: u8, v: [u32; 4]) {
        c.st.regs[vf_lo(i).0 as usize] = v[0] as u64 | (v[1] as u64) << 32;
        c.st.regs[vf_hi(i).0 as usize] = v[2] as u64 | (v[3] as u64) << 32;
    }
    fn getv(c: &Cpu, i: u8) -> [u32; 4] {
        let lo = c.st.regs[vf_lo(i).0 as usize];
        let hi = c.st.regs[vf_hi(i).0 as usize];
        [lo as u32, (lo >> 32) as u32, hi as u32, (hi >> 32) as u32]
    }
    fn set_acc(c: &mut Cpu, v: [u32; 4]) {
        c.st.regs[VACC_LO.0 as usize] = v[0] as u64 | (v[1] as u64) << 32;
        c.st.regs[VACC_HI.0 as usize] = v[2] as u64 | (v[3] as u64) << 32;
    }
    fn acc(c: &Cpu) -> [u32; 4] {
        let lo = c.st.regs[VACC_LO.0 as usize];
        let hi = c.st.regs[VACC_HI.0 as usize];
        [lo as u32, (lo >> 32) as u32, hi as u32, (hi >> 32) as u32]
    }
    fn run(c: &mut Cpu, n: usize) {
        for _ in 0..n {
            c.ok();
        }
    }
    /// One fd-form op `vf3 = vf1 <op> vf2` on fresh registers (vf3 = junk).
    fn one(op: VuArith, src: VuSrc, dest: u8, fs: [u32; 4], ft: [u32; 4]) -> [u32; 4] {
        let mut c = Cpu::new(&[vu_op(op, src, false, dest, 3, 1, 2)]);
        setv(&mut c, 1, fs);
        setv(&mut c, 2, ft);
        setv(
            &mut c,
            3,
            [0xDEAD_0001, 0xDEAD_0002, 0xDEAD_0003, 0xDEAD_0004],
        );
        c.ok();
        getv(&c, 3)
    }

    #[test]
    fn cross_product_opmula_opmsub() {
        // a = (1,2,3), b = (4,5,6). a x b = (2*6-3*5, 3*4-1*6, 1*5-2*4) = (-3, 6, -3).
        // OPMULA acc = (a.y*b.z, a.z*b.x, a.x*b.y) = (12, 12, 5);
        // OPMSUB vf3 = acc - (b.y*a.z, b.z*a.x, b.x*a.y) = (12-15, 12-6, 5-8).
        // -3.0 = 0xC0400000, 6.0 = 0x40C00000.
        let mut c = Cpu::new(&[
            vu_op(VuArith::Op, VuSrc::Vec, true, XYZ, 0, 1, 2),
            vu_op(VuArith::Op, VuSrc::Vec, false, XYZ, 3, 2, 1),
        ]);
        setv(&mut c, 1, [ONE, TWO, THREE, 0x1111_1111]);
        setv(&mut c, 2, [FOUR, FIVE, SIX, 0x2222_2222]);
        setv(&mut c, 3, [0, 0, 0, 0x3333_3333]);
        set_acc(&mut c, [0, 0, 0, 0x4444_4444]);
        c.ok();
        // 12.0 = 0x41400000, 5.0 = 0x40A00000; w of ACC untouched.
        assert_eq!(acc(&c), [0x4140_0000, 0x4140_0000, FIVE, 0x4444_4444]);
        c.ok();
        assert_eq!(getv(&c, 3), [0xC040_0000, SIX, 0xC040_0000, 0x3333_3333]);
        // Inputs untouched.
        assert_eq!(getv(&c, 1), [ONE, TWO, THREE, 0x1111_1111]);
        assert_eq!(getv(&c, 2), [FOUR, FIVE, SIX, 0x2222_2222]);
    }

    #[test]
    fn cross_product_second_vector_pair() {
        // a = (2,3,1), b = (1,2,3): a x b = (3*3-1*2, 1*1-2*3, 2*2-3*1) = (7, -5, 1).
        // -5.0 = 0xC0A00000.
        let mut c = Cpu::new(&[
            vu_op(VuArith::Op, VuSrc::Vec, true, XYZ, 0, 1, 2),
            vu_op(VuArith::Op, VuSrc::Vec, false, XYZ, 3, 2, 1),
        ]);
        setv(&mut c, 1, [TWO, THREE, ONE, 0]);
        setv(&mut c, 2, [ONE, TWO, THREE, 0]);
        setv(&mut c, 3, [0, 0, 0, 0xCAFE_F00D]);
        run(&mut c, 2);
        assert_eq!(getv(&c, 3), [SEVEN, 0xC0A0_0000, ONE, 0xCAFE_F00D]);
    }

    #[test]
    fn dest_mask_keeps_other_lanes_fd_form() {
        // vadd.xz vf3, vf1, vf2 (dest x=8 | z=2): x = 1+10 = 11 = 0x41300000,
        // z = 3+30 = 33 = 1.03125 * 2^5 = 0x42040000. y, w keep vf3.
        // 10 = 0x41200000, 20 = 0x41A00000, 30 = 0x41F00000, 40 = 0x42200000.
        let ft = [0x4120_0000, 0x41A0_0000, 0x41F0_0000, 0x4220_0000];
        let r = one(
            VuArith::Add,
            VuSrc::Vec,
            0b1010,
            [ONE, TWO, THREE, FOUR],
            ft,
        );
        assert_eq!(r, [0x4130_0000, 0xDEAD_0002, 0x4204_0000, 0xDEAD_0004]);
        // dest w only: w = 4 + 40 = 44 = 1.375 * 2^5 = 0x42300000.
        let r = one(
            VuArith::Add,
            VuSrc::Vec,
            0b0001,
            [ONE, TWO, THREE, FOUR],
            ft,
        );
        assert_eq!(r, [0xDEAD_0001, 0xDEAD_0002, 0xDEAD_0003, 0x4230_0000]);
    }

    #[test]
    fn dest_mask_keeps_other_lanes_acc_form() {
        // vadda.yw ACC, vf1, vf2 (dest y=4 | w=1): y = 2+20 = 22 = 1.375 * 2^4
        // = 0x41B00000, w = 4+40 = 44 = 0x42300000. x, z of ACC unchanged;
        // no vf is written.
        let ft = [0x4120_0000, 0x41A0_0000, 0x41F0_0000, 0x4220_0000];
        let mut c = Cpu::new(&[vu_op(VuArith::Add, VuSrc::Vec, true, 0b0101, 0, 1, 2)]);
        setv(&mut c, 1, [ONE, TWO, THREE, FOUR]);
        setv(&mut c, 2, ft);
        set_acc(&mut c, [0xA0A0_0001, 0xA0A0_0002, 0xA0A0_0003, 0xA0A0_0004]);
        c.ok();
        assert_eq!(
            acc(&c),
            [0xA0A0_0001, 0x41B0_0000, 0xA0A0_0003, 0x4230_0000]
        );
        assert_eq!(getv(&c, 1), [ONE, TWO, THREE, FOUR]);
        assert_eq!(getv(&c, 2), ft);
        assert_eq!(getv(&c, 3), [0; 4]);
    }

    #[test]
    fn broadcast_lanes_mul() {
        // vf1 = (1,2,3,4), vf2 = (5,6,7,8); vmul<bc>.xyzw vf3 = vf1 * vf2.<bc>.
        // 10 = 0x41200000, 15 = 0x41700000, 20 = 0x41A00000,
        // 12 = 0x41400000, 18 = 0x41900000, 24 = 0x41C00000,
        // 14 = 0x41600000, 21 = 1.3125 * 2^4 = 0x41A80000, 28 = 0x41E00000,
        // 16 = 0x41800000, 32 = 0x42000000.
        let ft = [FIVE, SIX, SEVEN, EIGHT];
        let fs = [ONE, TWO, THREE, FOUR];
        let want = [
            [FIVE, 0x4120_0000, 0x4170_0000, 0x41A0_0000],  // x: *5
            [SIX, 0x4140_0000, 0x4190_0000, 0x41C0_0000],   // y: *6
            [SEVEN, 0x4160_0000, 0x41A8_0000, 0x41E0_0000], // z: *7
            [EIGHT, 0x4180_0000, 0x41C0_0000, 0x4200_0000], // w: *8
        ];
        for (b, w) in want.iter().enumerate() {
            assert_eq!(
                one(VuArith::Mul, VuSrc::Bc(b as u8), XYZW, fs, ft),
                *w,
                "lane {b}"
            );
        }
        // vsubz.xyzw: vf1 - 7 = (-6, -5, -4, -3).
        assert_eq!(
            one(VuArith::Sub, VuSrc::Bc(2), XYZW, fs, ft),
            [0xC0C0_0000, 0xC0A0_0000, 0xC080_0000, 0xC040_0000]
        );
    }

    #[test]
    fn i_and_q_operands() {
        // I = 2.0: vmuli = (2,4,6,8); Q = 0.5: vaddq = (1.5,2.5,3.5,4.5);
        // vsubi = (1-2, 2-2, 3-2, 4-2) = (-1,0,1,2); vf2 is never read.
        let mut c = Cpu::new(&[
            vu_op(VuArith::Mul, VuSrc::I, false, XYZW, 3, 1, 0),
            vu_op(VuArith::Add, VuSrc::Q, false, XYZW, 4, 1, 0),
            vu_op(VuArith::Sub, VuSrc::I, false, XYZW, 5, 1, 0),
        ]);
        setv(&mut c, 1, [ONE, TWO, THREE, FOUR]);
        setv(&mut c, 2, [0x1234_5678; 4]);
        c.st.regs[VU0_I.0 as usize] = TWO as u64;
        c.st.regs[VU0_Q.0 as usize] = 0x3F00_0000;
        run(&mut c, 3);
        assert_eq!(getv(&c, 3), [TWO, FOUR, SIX, EIGHT]);
        // 1.5 = 0x3FC00000, 2.5 = 0x40200000, 3.5 = 0x40600000, 4.5 = 0x40900000.
        assert_eq!(
            getv(&c, 4),
            [0x3FC0_0000, 0x4020_0000, 0x4060_0000, 0x4090_0000]
        );
        // -1.0 = 0xBF800000, 0 = 0, 1.0, 2.0.
        assert_eq!(getv(&c, 5), [0xBF80_0000, 0, ONE, TWO]);
    }

    #[test]
    fn madd_msub_accumulate_through_acc() {
        // vf1 = (1,2,3,4), vf2 = (5,6,7,8).
        // vmula:   ACC = vf1*vf2          = (5, 12, 21, 32)
        // vmadda:  ACC += vf1*vf1 = +(1,4,9,16) = (6, 16, 30, 48)
        // vmadd:   vf3 = ACC + vf1*vf2    = (11, 28, 51, 80)
        // vmsub:   vf4 = ACC - vf1*vf1    = (5, 12, 21, 32)
        // 12 = 0x41400000, 21 = 0x41A80000, 32 = 0x42000000, 6 = 0x40C00000,
        // 16 = 0x41800000, 30 = 0x41F00000, 48 = 1.5*2^5 = 0x42400000,
        // 11 = 0x41300000, 28 = 0x41E00000, 51 = 1.59375*2^5 = 0x424C0000,
        // 80 = 1.25*2^6 = 0x42A00000.
        let mut c = Cpu::new(&[
            vu_op(VuArith::Mul, VuSrc::Vec, true, XYZW, 0, 1, 2),
            vu_op(VuArith::Madd, VuSrc::Vec, true, XYZW, 0, 1, 1),
            vu_op(VuArith::Madd, VuSrc::Vec, false, XYZW, 3, 1, 2),
            vu_op(VuArith::Msub, VuSrc::Vec, false, XYZW, 4, 1, 1),
        ]);
        setv(&mut c, 1, [ONE, TWO, THREE, FOUR]);
        setv(&mut c, 2, [FIVE, SIX, SEVEN, EIGHT]);
        c.ok();
        assert_eq!(acc(&c), [FIVE, 0x4140_0000, 0x41A8_0000, 0x4200_0000]);
        c.ok();
        let acc2 = [SIX, 0x4180_0000, 0x41F0_0000, 0x4240_0000];
        assert_eq!(acc(&c), acc2);
        // ACC forms never write a vf.
        assert_eq!(getv(&c, 1), [ONE, TWO, THREE, FOUR]);
        assert_eq!(getv(&c, 2), [FIVE, SIX, SEVEN, EIGHT]);
        assert_eq!(getv(&c, 3), [0; 4]);
        c.ok();
        assert_eq!(
            getv(&c, 3),
            [0x4130_0000, 0x41E0_0000, 0x424C_0000, 0x42A0_0000]
        );
        // fd forms leave ACC alone.
        assert_eq!(acc(&c), acc2);
        c.ok();
        assert_eq!(getv(&c, 4), [FIVE, 0x4140_0000, 0x41A8_0000, 0x4200_0000]);
        assert_eq!(acc(&c), acc2);
    }

    #[test]
    fn vf0_reads_constant_and_ignores_writes() {
        // vaddw.x vf1, vf0, vf0: x = 0 + w(vf0) = 0 + 1.0; others keep.
        // vadd.xyzw vf0, vf1, vf1 must not change vf0; then
        // vadd.xyzw vf2, vf0, vf0 = (0, 0, 0, 2.0).
        let mut c = Cpu::new(&[
            vu_op(VuArith::Add, VuSrc::Bc(3), false, 0b1000, 1, 0, 0),
            vu_op(VuArith::Add, VuSrc::Vec, false, XYZW, 0, 1, 1),
            vu_op(VuArith::Add, VuSrc::Vec, false, XYZW, 2, 0, 0),
        ]);
        setv(
            &mut c,
            1,
            [0x7777_0001, 0x7777_0002, 0x7777_0003, 0x7777_0004],
        );
        run(&mut c, 3);
        assert_eq!(getv(&c, 1), [ONE, 0x7777_0002, 0x7777_0003, 0x7777_0004]);
        assert_eq!(getv(&c, 2), [0, 0, 0, TWO]);
    }

    #[test]
    fn overflow_saturates_and_exponent_255_is_ordinary() {
        // x: max * 2 = 0x7FFFFFFF; y: -max * 2 = 0xFFFFFFFF;
        // z: 0x7F000000 (2^127) * 2 = 2^128 = 0x7F800000 (exp 255, no saturation);
        // w: 2 * 2 = 4.
        let r = one(
            VuArith::Mul,
            VuSrc::Vec,
            XYZW,
            [0x7FFF_FFFF, 0xFFFF_FFFF, 0x7F00_0000, TWO],
            [TWO; 4],
        );
        assert_eq!(r, [0x7FFF_FFFF, 0xFFFF_FFFF, 0x7F80_0000, FOUR]);
        // Exponent-255 inputs: 2^128 * 0.5 = 2^127 = 0x7F000000;
        // 0x7FC00001 (1.5000001 * 2^128) * 0.5 = 0x7F400001;
        // -2^128 * 0.5 = 0xFF000000; 2^128 * 1.0 = 0x7F800000.
        let r = one(
            VuArith::Mul,
            VuSrc::Vec,
            XYZW,
            [0x7F80_0000, 0x7FC0_0001, 0xFF80_0000, 0x7F80_0000],
            [0x3F00_0000, 0x3F00_0000, 0x3F00_0000, ONE],
        );
        assert_eq!(r, [0x7F00_0000, 0x7F40_0001, 0xFF00_0000, 0x7F80_0000]);
        // Add overflow: max + max saturates.
        let r = one(
            VuArith::Add,
            VuSrc::Vec,
            0b1000,
            [0x7FFF_FFFF; 4],
            [0x7FFF_FFFF; 4],
        );
        assert_eq!(r[0], 0x7FFF_FFFF);
    }

    #[test]
    fn denormal_inputs_flush_to_zero() {
        // add: 0x00400000 (denormal) + 1.0 = 1.0; -denormal 0x80000001 + 1.0 = 1.0;
        // 0 + denormal = +0; denormal + (-0) = +0 (a zero sum is -0 only if both are -0).
        let r = one(
            VuArith::Add,
            VuSrc::Vec,
            XYZW,
            [0x0040_0000, 0x8000_0001, 0, 0x007F_FFFF],
            [ONE, ONE, 0x0040_0000, 0x8000_0000],
        );
        assert_eq!(r, [ONE, ONE, 0, 0]);
        // mul: denormal * 2.0 = +0; -denormal * 1.0 = -0.
        let r = one(
            VuArith::Mul,
            VuSrc::Vec,
            0b1100,
            [0x0000_0001, 0x8000_0001, 0, 0],
            [TWO, ONE, 0, 0],
        );
        assert_eq!(r[..2], [0, 0x8000_0000]);
    }

    #[test]
    fn results_truncate_toward_zero() {
        // 1.0 + 2^-24 (0x33800000) = 1 + 2^-24 -> 1.0 (not rounded up);
        // 1.0 + 2^-23 (0x34000000) = 0x3F800001 exactly;
        // 1.0 - 2^-24 (0xB3800000) = 0x3F7FFFFF exactly;
        // 1.0 - 1.25·2^-24 (0xB3A00000) = 1 - 2^-24 - 2^-26 truncates to
        // 0x3F7FFFFE (round-to-nearest would give 0x3F7FFFFF). (An operand 25+
        // exponents smaller is dropped entirely, D93: 1.0 - 2^-25 = 1.0.)
        let r = one(
            VuArith::Add,
            VuSrc::Vec,
            XYZW,
            [ONE; 4],
            [0x3380_0000, 0x3400_0000, 0xB380_0000, 0xB3A0_0000],
        );
        assert_eq!(r, [ONE, 0x3F80_0001, 0x3F7F_FFFF, 0x3F7F_FFFE]);
        // 1.5 * (1 + 2^-23) = 1.5 + 2^-23 + 2^-24: truncation gives 0x3FC00001,
        // IEEE nearest-even would give 0x3FC00002.
        let r = one(
            VuArith::Mul,
            VuSrc::Vec,
            0b1000,
            [0x3FC0_0000; 4],
            [0x3F80_0001; 4],
        );
        assert_eq!(r[0], 0x3FC0_0001);
        // madd = ACC + truncated product: ACC = 1.0 (vmula 1.0 * 1.0), then
        // 1.0 + 0x3FC00001 = 2.5 + 2^-23 which truncates to 2.5 = 0x40200000
        // (a rounded-up product would give 0x40200001).
        let mut c = Cpu::new(&[
            vu_op(VuArith::Mul, VuSrc::Vec, true, XYZW, 0, 1, 1),
            vu_op(VuArith::Madd, VuSrc::Vec, false, 0b1000, 3, 2, 4),
        ]);
        setv(&mut c, 1, [ONE; 4]);
        setv(&mut c, 2, [0x3FC0_0000; 4]);
        setv(&mut c, 4, [0x3F80_0001; 4]);
        run(&mut c, 2);
        assert_eq!(getv(&c, 3)[0], 0x4020_0000);
    }

    // ---------------------------------------------------------- D54: part 2

    use pc_port_arch_mips::{vi, TRAP_VU, VU0_CLIP, VU0_MAC, VU0_R, VU0_STATUS};
    use pc_port_ir::RegId;

    const MAXF: u32 = 0x7FFF_FFFF;
    const NMAXF: u32 = 0xFFFF_FFFF;
    const NONE: u32 = 0xBF80_0000; // -1.0
    const JUNK: [u32; 4] = [0xDEAD_0001, 0xDEAD_0002, 0xDEAD_0003, 0xDEAD_0004];

    fn setr(c: &mut Cpu, r: RegId, v: u64) {
        c.st.regs[r.0 as usize] = v;
    }
    fn getr(c: &Cpu, r: RegId) -> u64 {
        c.st.regs[r.0 as usize]
    }
    /// `vf3 = op(vf1)` on the lanes of `dest`; vf3 starts as JUNK.
    fn un(op: VuUnary, dest: u8, fs: [u32; 4]) -> [u32; 4] {
        let mut c = Cpu::new(&[vu_un(op, dest, 3, 1)]);
        setv(&mut c, 1, fs);
        setv(&mut c, 3, JUNK);
        c.ok();
        getv(&c, 3)
    }
    /// Runs one VU0 op with vf1/vf2 and the MAC/status flags preset.
    fn flagged(op: Op, fs: [u32; 4], ft: [u32; 4], mac: u32, status: u32) -> Cpu {
        let mut c = Cpu::new(&[op]);
        setv(&mut c, 1, fs);
        setv(&mut c, 2, ft);
        setr(&mut c, VU0_MAC, mac as u64);
        setr(&mut c, VU0_STATUS, status as u64);
        c.ok();
        c
    }
    fn cfc2(rd: u8, setup: &[(RegId, u64)]) -> u64 {
        let mut c = Cpu::new(&[Op::Cfc2 {
            rt: T0,
            rd,
            il: false,
        }]);
        c.set(T0, 0x5555);
        for &(r, v) in setup {
            setr(&mut c, r, v);
        }
        c.ok();
        c.r(T0)
    }
    /// Real-PS2 reads (ps2autotests cpu/vu0_macro/transfer, D93): vi19 and
    /// vi24 are constants, vi26 = TPC storage.
    #[test]
    fn cfc2_constant_registers_and_tpc() {
        assert_eq!(cfc2(19, &[]), 0x2E30);
        assert_eq!(cfc2(24, &[]), 0x0C0C);
        assert_eq!(cfc2(26, &[(pc_port_arch_mips::VU0_TPC, 0x1F)]), 0x1F);
    }
    fn ctc2(rd: u8, v: u64, setup: &[(RegId, u64)]) -> Cpu {
        let mut c = Cpu::new(&[Op::Ctc2 {
            rt: A0,
            rd,
            il: false,
        }]);
        c.set(A0, v);
        for &(r, x) in setup {
            setr(&mut c, r, x);
        }
        c.ok();
        c
    }

    #[test]
    fn mac_and_status_flags_per_lane() {
        // vadd.xyzw vf3 = vf1 + vf2 with
        //  x: 1.0 + -1.0 = +0          -> Z
        //  y: -2.0 + 1.0 = -1.0        -> S
        //  z: max + max overflows      -> O (result 0x7FFFFFFF, sign +)
        //  w: 0x00800001 + 0x80800000 = 2^-149 (exact, non-zero, below the
        //     smallest normal) -> packed as +0 -> Z and U.
        // MAC bit of lane l (x -> b = 3 .. w -> b = 0): Z = b, S = b+4, U = b+8, O = b+12.
        //  Z: x (bit 3) + w (bit 0) = 0x9;  S: y (bit 2+4) = 0x40;
        //  U: w (bit 0+8) = 0x100;          O: z (bit 1+12) = 0x2000.
        // MAC = 0x2149. Status bits 0..3 = Z|S|U|O = 0xF, sticky 6..9 = 0x3C0.
        let op = vu_op(VuArith::Add, VuSrc::Vec, false, XYZW, 3, 1, 2);
        let fs = [ONE, 0xC000_0000, MAXF, 0x0080_0001];
        let ft = [NONE, ONE, MAXF, 0x8080_0000];
        let c = flagged(op, fs, ft, 0xFFFF, 0);
        assert_eq!(getv(&c, 3), [0, NONE, MAXF, 0]);
        assert_eq!(getr(&c, VU0_MAC), 0x2149);
        assert_eq!(getr(&c, VU0_STATUS), 0x3CF);
        // A second op with no flags: MAC = 0, the non-sticky bits 0..3 are
        // replaced by 0, the sticky bits 6..9 stay: status = 0x3C0.
        let mut c2 = Cpu::new(&[op, vu_op(VuArith::Add, VuSrc::Vec, false, XYZW, 4, 5, 5)]);
        setv(&mut c2, 1, fs);
        setv(&mut c2, 2, ft);
        setv(&mut c2, 5, [ONE; 4]);
        run(&mut c2, 2);
        assert_eq!(getv(&c2, 4), [TWO; 4]);
        assert_eq!(getr(&c2, VU0_MAC), 0);
        assert_eq!(getr(&c2, VU0_STATUS), 0x3C0);
    }

    #[test]
    fn mac_covers_only_dest_lanes_and_keeps_id_bits() {
        // vsub.x: only x counts; y (max - -max) would overflow.
        // x = 1.0 - 2.0 = -1.0: S of lane x = bit 7 (0x80);
        // status: S (bit 1) + sticky S (bit 7) = 0x82; I/D (0x30) and their
        // sticky copies (0xC00) are kept; the old Z (bit 0) is replaced.
        let op = vu_op(VuArith::Sub, VuSrc::Vec, false, 0b1000, 3, 1, 2);
        let c = flagged(op, [ONE, MAXF, 0, ONE], [TWO, NMAXF, 0, ONE], 0x5555, 0xC31);
        assert_eq!(getv(&c, 3)[0], NONE);
        assert_eq!(getr(&c, VU0_MAC), 0x80);
        assert_eq!(getr(&c, VU0_STATUS), 0xC30 | 0x82);
    }

    #[test]
    fn acc_forms_set_flags_too() {
        // vadda.xyzw: z = max + max overflows -> O of lane z = bit 13 = 0x2000;
        // status O (bit 3) + sticky O (bit 9) = 0x208.
        let op = vu_op(VuArith::Add, VuSrc::Vec, true, XYZW, 0, 1, 2);
        let c = flagged(op, [ONE, ONE, MAXF, ONE], [ONE, ONE, MAXF, ONE], 0, 0);
        assert_eq!(acc(&c), [TWO, TWO, MAXF, TWO]);
        assert_eq!(getr(&c, VU0_MAC), 0x2000);
        assert_eq!(getr(&c, VU0_STATUS), 0x208);
    }

    #[test]
    fn madd_flags_come_from_the_final_sum() {
        // (a) product overflows, sum does not: ACC = -max, vmadd.x max * 2.0.
        // The product saturates to +max, ACC + product = -max + max = +0
        // exactly: Z only (lane x Z = bit 3 = 0x8), no O. Status Z + sticky Z.
        let mut c = Cpu::new(&[vu_op(VuArith::Madd, VuSrc::Vec, false, 0b1000, 3, 1, 2)]);
        setv(&mut c, 1, [MAXF, 0, 0, 0]);
        setv(&mut c, 2, [TWO, 0, 0, 0]);
        set_acc(&mut c, [NMAXF, 0, 0, 0]);
        c.ok();
        assert_eq!(getv(&c, 3)[0], 0);
        assert_eq!(getr(&c, VU0_MAC), 0x8);
        assert_eq!(getr(&c, VU0_STATUS), 0x1 | 0x40);
        // (b) the product is fine, the sum overflows: ACC = max, max * 1.0 = max,
        // sum saturates: O of lane x = bit 15 = 0x8000, result 0x7FFFFFFF.
        let mut c = Cpu::new(&[vu_op(VuArith::Madd, VuSrc::Vec, false, 0b1000, 3, 1, 2)]);
        setv(&mut c, 1, [MAXF, 0, 0, 0]);
        setv(&mut c, 2, [ONE, 0, 0, 0]);
        set_acc(&mut c, [MAXF, 0, 0, 0]);
        c.ok();
        assert_eq!(getv(&c, 3)[0], MAXF);
        assert_eq!(getr(&c, VU0_MAC), 0x8000);
        assert_eq!(getr(&c, VU0_STATUS), 0x8 | 0x200);
        // (c) MSUB, like (a): ACC = max, product max * 2.0 saturates to +max,
        // ACC - product = +0: Z only.
        let mut c = Cpu::new(&[vu_op(VuArith::Msub, VuSrc::Vec, false, 0b1000, 3, 1, 2)]);
        setv(&mut c, 1, [MAXF, 0, 0, 0]);
        setv(&mut c, 2, [TWO, 0, 0, 0]);
        set_acc(&mut c, [MAXF, 0, 0, 0]);
        c.ok();
        assert_eq!(getv(&c, 3)[0], 0);
        assert_eq!(getr(&c, VU0_MAC), 0x8);
    }

    #[test]
    fn non_fmac_ops_leave_flags_alone() {
        // MAX, MINI, ABS, MOVE, MR32, ITOF, FTOI and CLIP touch neither MAC nor status.
        let ops = [
            vu_op(VuArith::Max, VuSrc::Vec, false, XYZW, 3, 1, 2),
            vu_op(VuArith::Min, VuSrc::Bc(1), false, XYZW, 3, 1, 2),
            vu_un(VuUnary::Abs, XYZW, 3, 1),
            vu_un(VuUnary::Move, XYZW, 3, 1),
            vu_un(VuUnary::Mr32, XYZW, 3, 1),
            vu_un(VuUnary::Itof(1), XYZW, 3, 1),
            vu_un(VuUnary::Ftoi(1), XYZW, 3, 1),
            Op::VuClip { fs: 1, ft: 2 },
        ];
        for op in ops {
            let c = flagged(op, [MAXF, ONE, 0, 0x8000_0000], [ONE; 4], 0x1234, 0x2A5);
            assert_eq!(getr(&c, VU0_MAC), 0x1234, "{op:?}");
            assert_eq!(getr(&c, VU0_STATUS), 0x2A5, "{op:?}");
        }
    }

    fn div_op(fs: u8, fsf: u8, ft: u8, ftf: u8) -> Op {
        vu_div(VuDiv::Div, fs, fsf, ft, ftf)
    }

    #[test]
    fn divide_unit_values_and_flags() {
        // 1.0 / +0: D (bit 5) + sticky D (bit 11) = 0x820, Q = +max.
        let c = flagged(div_op(1, 0, 2, 0), [ONE; 4], [0; 4], 0x77, 0);
        assert_eq!(getr(&c, VU0_Q), MAXF as u64);
        assert_eq!(getr(&c, VU0_STATUS), 0x820);
        assert_eq!(getr(&c, VU0_MAC), 0x77, "DIV leaves MAC alone");
        // -1.0 / +0 = -max.
        let c = flagged(div_op(1, 0, 2, 0), [NONE; 4], [0; 4], 0, 0);
        assert_eq!(getr(&c, VU0_Q), NMAXF as u64);
        assert_eq!(getr(&c, VU0_STATUS), 0x820);
        // 0 / 0: I (bit 4) + sticky I (bit 10) = 0x410, no D.
        let c = flagged(div_op(1, 0, 2, 0), [0; 4], [0; 4], 0, 0);
        assert_eq!(getr(&c, VU0_STATUS), 0x410);
        // A denormal divisor counts as zero: 1.0 / 0x00000001 -> D.
        let c = flagged(div_op(1, 0, 2, 0), [ONE; 4], [1; 4], 0, 0);
        assert_eq!(getr(&c, VU0_STATUS), 0x820);
        // Field selection and truncation: vf1 = (1,2,3,4), vf2 = (5,6,7,8);
        // vdiv Q, vf1w, vf2y = 4/6 = 2/3 = 1.0101..b * 2^-1: 23 fraction bits
        // 0101 0101 0101 0101 0101 010|1.. -> rounded to nearest 0x2AAAAB,
        // exponent 126 -> 0x3F2AAAAB (DIV rounds to nearest, D93). The old I/D (0x30) are
        // replaced by 0; Z/S/U/O (0xF) and the sticky bits (0xFC0) stay.
        let c = flagged(
            div_op(1, 3, 2, 1),
            [ONE, TWO, THREE, FOUR],
            [FIVE, SIX, SEVEN, EIGHT],
            0,
            0xFFF,
        );
        assert_eq!(getr(&c, VU0_Q), 0x3F2A_AAAB);
        assert_eq!(getr(&c, VU0_STATUS), 0xFCF);
        // Exact: vf1.y = 6 over vf2.w = 2 = 3.
        let c = flagged(
            div_op(1, 1, 2, 3),
            [ONE, SIX, THREE, FOUR],
            [FIVE, SIX, SEVEN, TWO],
            0,
            0,
        );
        assert_eq!(getr(&c, VU0_Q), THREE as u64);
    }

    #[test]
    fn sqrt_and_rsqrt_values_and_flags() {
        let sq = |ftf| vu_div(VuDiv::Sqrt, 0, 0, 2, ftf);
        // sqrt(-4.0) = sqrt(|x|) = 2.0 with I (0x410).
        let c = flagged(sq(0), [0; 4], [0xC080_0000; 4], 0, 0);
        assert_eq!(getr(&c, VU0_Q), TWO as u64);
        assert_eq!(getr(&c, VU0_STATUS), 0x410);
        // sqrt(9.0) = 3.0 from lane y; the old I/D bits (0x30) are cleared
        // and their sticky copies (0xC00) stay.
        let c = flagged(sq(1), [0; 4], [0, 0x4110_0000, 0, 0], 0, 0xC30);
        assert_eq!(getr(&c, VU0_Q), THREE as u64);
        assert_eq!(getr(&c, VU0_STATUS), 0xC00);
        // sqrt(+0): Q = 0, no flags.
        let c = flagged(sq(0), [0; 4], [0; 4], 0, 0);
        assert_eq!(getr(&c, VU0_Q), 0);
        assert_eq!(getr(&c, VU0_STATUS), 0);
        // rsqrt: Q = fs.z / sqrt(ft.w) = 8.0 / sqrt(4.0) = 4.0.
        let rs = |fsf, ftf| vu_div(VuDiv::Rsqrt, 1, fsf, 2, ftf);
        let c = flagged(rs(2, 3), [0, 0, EIGHT, 0], [0, 0, 0, FOUR], 0, 0);
        assert_eq!(getr(&c, VU0_Q), FOUR as u64);
        assert_eq!(getr(&c, VU0_STATUS), 0);
        // 8.0 / sqrt(-4.0) = 4.0 with I.
        let c = flagged(rs(2, 3), [0, 0, EIGHT, 0], [0, 0, 0, 0xC080_0000], 0, 0);
        assert_eq!(getr(&c, VU0_Q), FOUR as u64);
        assert_eq!(getr(&c, VU0_STATUS), 0x410);
        // 1.0 / sqrt(0): division by zero: D (0x820), Q = +max.
        let c = flagged(rs(0, 0), [ONE; 4], [0; 4], 0, 0);
        assert_eq!(getr(&c, VU0_Q), MAXF as u64);
        assert_eq!(getr(&c, VU0_STATUS), 0x820);
        // 0 / sqrt(0): I (0x410).
        let c = flagged(rs(0, 0), [0; 4], [0; 4], 0, 0);
        assert_eq!(getr(&c, VU0_STATUS), 0x410);
    }

    #[test]
    fn q_register_feeds_q_forms_after_div() {
        // vdiv Q, vf1x, vf2x = 1/4 = 0.25 (0x3E800000); vmulq.xyzw vf3 = vf1 * Q.
        let mut c = Cpu::new(&[
            div_op(1, 0, 2, 0),
            vu_op(VuArith::Mul, VuSrc::Q, false, XYZW, 3, 1, 0),
        ]);
        setv(&mut c, 1, [ONE, TWO, THREE, FOUR]);
        setv(&mut c, 2, [FOUR, 0, 0, 0]);
        run(&mut c, 2);
        assert_eq!(getr(&c, VU0_Q), 0x3E80_0000);
        // 0.25, 0.5 = 0x3F000000, 0.75 = 0x3F400000, 1.0.
        assert_eq!(getv(&c, 3), [0x3E80_0000, 0x3F00_0000, 0x3F40_0000, ONE]);
    }

    #[test]
    fn nop_and_waitq_do_nothing() {
        for w in [false, true] {
            let mut c = Cpu::new(&[Op::VuNop { waitq: w }]);
            setv(&mut c, 1, [ONE; 4]);
            setr(&mut c, VU0_Q, 7);
            let before = c.st.clone();
            c.ok();
            for r in 0..c.st.regs.len() {
                if r == pc_port_arch_mips::PC.0 as usize
                    || r == pc_port_arch_mips::NPC.0 as usize
                    || r == pc_port_arch_mips::CLK.0 as usize
                {
                    continue;
                }
                assert_eq!(c.st.regs[r], before.regs[r], "reg {r}");
            }
        }
    }

    #[test]
    fn clip_judgement_and_shifting() {
        // vclipw.xyz vf1, vf2w. Bits: 0 +x, 1 -x, 2 +y, 3 -y, 4 +z, 5 -z.
        // 1st: |w| = 2.0, fs = (3, -3, 1): +x (bit 0) and -y (bit 3) = 0x9.
        // 2nd: w = -2.0 (|w| = 2): fs = (-5, 0.5, 2.5): -x (bit 1), +z (bit 4)
        // = 0x12; clip = 0x9 << 6 | 0x12 = 0x240 | 0x12 = 0x252.
        // 3rd: fs = (2, -2, 2) is exactly |w|: strict compares, nothing set;
        // clip = 0x252 << 6 = 0x9480.
        let mut c = Cpu::new(&[Op::VuClip { fs: 1, ft: 2 }; 3]);
        setr(&mut c, VU0_MAC, 0x1234);
        setv(&mut c, 1, [THREE, 0xC040_0000, ONE, 0]);
        setv(&mut c, 2, [0, 0, 0, TWO]);
        c.ok();
        assert_eq!(getr(&c, VU0_CLIP), 0x9);
        setv(&mut c, 1, [0xC0A0_0000, 0x3F00_0000, 0x4020_0000, 0]);
        setv(&mut c, 2, [0, 0, 0, 0xC000_0000]);
        c.ok();
        assert_eq!(getr(&c, VU0_CLIP), 0x252);
        setv(&mut c, 1, [TWO, 0xC000_0000, TWO, 0]);
        c.ok();
        assert_eq!(getr(&c, VU0_CLIP), 0x9480);
        assert_eq!(getr(&c, VU0_MAC), 0x1234);
        // The flag keeps 24 bits: all ones shifted by 6 = 0xFFFFC0.
        let mut c = Cpu::new(&[Op::VuClip { fs: 1, ft: 2 }]);
        setr(&mut c, VU0_CLIP, 0xFF_FFFF);
        setv(&mut c, 2, [0, 0, 0, TWO]);
        c.ok();
        assert_eq!(getr(&c, VU0_CLIP), 0xFF_FFC0);
        // (4, -4, 4) vs 2: +x (bit 0), -y (bit 3), +z (bit 4) = 1 | 8 | 16 = 0x19.
        let mut c = Cpu::new(&[Op::VuClip { fs: 1, ft: 2 }]);
        setv(&mut c, 1, [FOUR, 0xC080_0000, FOUR, 0]);
        setv(&mut c, 2, [0, 0, 0, TWO]);
        c.ok();
        assert_eq!(getr(&c, VU0_CLIP), 0x19);
        // (-4, 4, -4) vs 2: -x (bit 1), +y (bit 2), -z (bit 5) = 2 | 4 | 32 = 0x26.
        let mut c = Cpu::new(&[Op::VuClip { fs: 1, ft: 2 }]);
        setv(&mut c, 1, [0xC080_0000, FOUR, 0xC080_0000, 0]);
        setv(&mut c, 2, [0, 0, 0, TWO]);
        c.ok();
        assert_eq!(getr(&c, VU0_CLIP), 0x26);
        // Denormal operands count as zero: fs = (denormal, -denormal) vs w = 0.
        let mut c = Cpu::new(&[Op::VuClip { fs: 1, ft: 2 }]);
        setv(&mut c, 1, [1, 0x8000_0001, 0, 0]);
        setv(&mut c, 2, [0, 0, 0, 0]);
        c.ok();
        assert_eq!(getr(&c, VU0_CLIP), 0);
    }

    #[test]
    fn itof_each_scale() {
        // ITOF0: 1 -> 1.0, -1 -> -1.0, 0 -> 0, 0x7FFFFFFF = 2^31 - 1 truncates
        // to 24 bits: 1.11..1b (23 ones) * 2^30 = 0x4EFFFFFF (nearest would
        // be 0x4F000000).
        assert_eq!(
            un(VuUnary::Itof(0), XYZW, [1, 0xFFFF_FFFF, 0, 0x7FFF_FFFF]),
            [ONE, NONE, 0, 0x4EFF_FFFF]
        );
        // ITOF4 (divide by 16): 0x18 = 24 -> 1.5; 0x1800 = 6144 -> 384 = 1.5 * 2^8
        // (exp 135: 0x43800000 | 0x400000); 0xC000 = 49152 -> 3072 = 1.5 * 2^11
        // (exp 138: 0x45000000 | 0x400000); -0x18 -> -1.5.
        assert_eq!(
            un(VuUnary::Itof(1), XYZW, [0x18, 0x1800, 0xC000, 0xFFFF_FFE8]),
            [0x3FC0_0000, 0x43C0_0000, 0x4540_0000, 0xBFC0_0000]
        );
        // ITOF12 (divide by 4096): 0x18 -> 1.5 * 2^-8 (exp 119 = 0x77:
        // 0x3B800000 | 0x400000); 0x1800 -> 1.5; 0xC000 -> 12 = 1.5 * 2^3
        // (exp 130: 0x41000000 | 0x400000); -0x1800 -> -1.5.
        assert_eq!(
            un(VuUnary::Itof(2), XYZW, [0x18, 0x1800, 0xC000, 0xFFFF_E800]),
            [0x3BC0_0000, 0x3FC0_0000, 0x4140_0000, 0xBFC0_0000]
        );
        // ITOF15 (divide by 32768): 0x18 -> 1.5 * 2^-11 (exp 116 = 0x74:
        // 0x3A000000 | 0x400000); 0x1800 -> 1.5 * 2^-3 (exp 124 = 0x7C:
        // 0x3E000000 | 0x400000); 0xC000 -> 1.5; 0x8000 -> 1.0.
        assert_eq!(
            un(VuUnary::Itof(3), XYZW, [0x18, 0x1800, 0xC000, 0x8000]),
            [0x3A40_0000, 0x3E40_0000, 0x3FC0_0000, ONE]
        );
        // Dest mask: only y.
        assert_eq!(
            un(VuUnary::Itof(2), 0b0100, [0, 0x1800, 0, 0]),
            [JUNK[0], 0x3FC0_0000, JUNK[2], JUNK[3]]
        );
    }

    #[test]
    fn ftoi_each_scale_and_saturation() {
        // FTOI0 truncates toward zero: -1.5 -> -1, 1.5 -> 1, 2.5 -> 2, 0.5 -> 0.
        assert_eq!(
            un(
                VuUnary::Ftoi(0),
                XYZW,
                [0xBFC0_0000, 0x3FC0_0000, 0x4020_0000, 0x3F00_0000]
            ),
            [0xFFFF_FFFF, 1, 2, 0]
        );
        // FTOI4 (x16): 2.5 -> 40 = 0x28; -2.5 -> -40 = 0xFFFFFFD8; 0.5 -> 8;
        // 0.0625 (2^-4 = 0x3D800000) -> 1.
        assert_eq!(
            un(
                VuUnary::Ftoi(1),
                XYZW,
                [0x4020_0000, 0xC020_0000, 0x3F00_0000, 0x3D80_0000]
            ),
            [0x28, 0xFFFF_FFD8, 8, 1]
        );
        // FTOI12 (x4096): 1.5 -> 6144 = 0x1800; -1.5 -> -6144 = 0xFFFFE800.
        assert_eq!(
            un(VuUnary::Ftoi(2), 0b1100, [0x3FC0_0000, 0xBFC0_0000, 0, 0]),
            [0x1800, 0xFFFF_E800, JUNK[2], JUNK[3]]
        );
        // FTOI15 (x32768): 1.5 -> 49152 = 0xC000; 0.75 (0x3F400000) -> 24576 = 0x6000.
        assert_eq!(
            un(VuUnary::Ftoi(3), 0b1100, [0x3FC0_0000, 0x3F40_0000, 0, 0]),
            [0xC000, 0x6000, JUNK[2], JUNK[3]]
        );
        // Saturation: FTOI0 of 2^31 (0x4F000000) -> 0x7FFFFFFF; -2^31
        // (0xCF000000) is exactly representable -> 0x80000000; -2^32
        // (0xCF800000) and -max -> 0x80000000; +max -> 0x7FFFFFFF.
        assert_eq!(
            un(
                VuUnary::Ftoi(0),
                XYZW,
                [0x4F00_0000, 0xCF00_0000, 0xCF80_0000, MAXF]
            ),
            [0x7FFF_FFFF, 0x8000_0000, 0x8000_0000, 0x7FFF_FFFF]
        );
        assert_eq!(
            un(VuUnary::Ftoi(0), 0b1000, [NMAXF, 0, 0, 0])[0],
            0x8000_0000
        );
        // FTOI4 of 2^27 (0x4D000000): 2^31 saturates; of -2^27 exactly -2^31.
        // FTOI15 of 2^16 (0x47800000): 2^31 saturates.
        assert_eq!(
            un(VuUnary::Ftoi(1), 0b1100, [0x4D00_0000, 0xCD00_0000, 0, 0])[..2],
            [0x7FFF_FFFF, 0x8000_0000]
        );
        assert_eq!(
            un(VuUnary::Ftoi(3), 0b1000, [0x4780_0000, 0, 0, 0])[0],
            0x7FFF_FFFF
        );
        // Denormal input = 0.
        assert_eq!(un(VuUnary::Ftoi(1), 0b1000, [1, 0, 0, 0])[0], 0);
    }

    #[test]
    fn mr32_rotates_lanes() {
        // (A, B, C, D) -> (B, C, D, A) (x <- y, y <- z, z <- w, w <- x).
        let v = [0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444];
        assert_eq!(
            un(VuUnary::Mr32, XYZW, v),
            [0x2222_2222, 0x3333_3333, 0x4444_4444, 0x1111_1111]
        );
        // Single lanes: x gets B, y gets C, z gets D, w gets A; others keep.
        assert_eq!(
            un(VuUnary::Mr32, 0b1000, v),
            [0x2222_2222, JUNK[1], JUNK[2], JUNK[3]]
        );
        assert_eq!(
            un(VuUnary::Mr32, 0b0100, v),
            [JUNK[0], 0x3333_3333, JUNK[2], JUNK[3]]
        );
        assert_eq!(
            un(VuUnary::Mr32, 0b0010, v),
            [JUNK[0], JUNK[1], 0x4444_4444, JUNK[3]]
        );
        assert_eq!(
            un(VuUnary::Mr32, 0b0001, v),
            [JUNK[0], JUNK[1], JUNK[2], 0x1111_1111]
        );
        // In place: vmr32 vf1, vf1 reads before it writes.
        let mut c = Cpu::new(&[vu_un(VuUnary::Mr32, XYZW, 1, 1)]);
        setv(&mut c, 1, v);
        c.ok();
        assert_eq!(
            getv(&c, 1),
            [0x2222_2222, 0x3333_3333, 0x4444_4444, 0x1111_1111]
        );
    }

    #[test]
    fn move_abs_and_vf0() {
        let v = [0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444];
        assert_eq!(
            un(VuUnary::Move, 0b0101, v),
            [JUNK[0], 0x2222_2222, JUNK[2], 0x4444_4444]
        );
        // ABS clears bit 31 only: -1.0 -> 1.0, 1.0, -0 -> +0, 0xFFFFFFFF -> max;
        // a denormal keeps its mantissa (pure bit operation).
        assert_eq!(
            un(VuUnary::Abs, XYZW, [NONE, ONE, 0x8000_0000, NMAXF]),
            [ONE, ONE, 0, MAXF]
        );
        assert_eq!(un(VuUnary::Abs, 0b1000, [0x8000_0001, 0, 0, 0])[0], 1);
        // vmove.xyzw vf0, vf1 is dropped; vmove.xyzw vf2, vf0 then gives
        // (0, 0, 0, 1.0).
        let mut c = Cpu::new(&[
            vu_un(VuUnary::Move, XYZW, 0, 1),
            vu_un(VuUnary::Move, XYZW, 2, 0),
        ]);
        setv(&mut c, 1, v);
        run(&mut c, 2);
        assert_eq!(getv(&c, 2), [0, 0, 0, ONE]);
    }

    #[test]
    fn max_and_mini_forms() {
        // vf1 = (1, -2, 3, -4), vf2 = (0.5, -3, 3.5, -1).
        let fs = [ONE, 0xC000_0000, THREE, 0xC080_0000];
        let ft = [0x3F00_0000, 0xC040_0000, 0x4060_0000, NONE];
        // vector: max = (1, -2, 3.5, -1); mini = (0.5, -3, 3, -4).
        assert_eq!(
            one(VuArith::Max, VuSrc::Vec, XYZW, fs, ft),
            [ONE, 0xC000_0000, 0x4060_0000, NONE]
        );
        assert_eq!(
            one(VuArith::Min, VuSrc::Vec, XYZW, fs, ft),
            [0x3F00_0000, 0xC040_0000, THREE, 0xC080_0000]
        );
        // broadcast x (0.5): max = (1, 0.5, 3, 0.5); mini = (0.5, -2, 0.5, -4).
        assert_eq!(
            one(VuArith::Max, VuSrc::Bc(0), XYZW, fs, ft),
            [ONE, 0x3F00_0000, THREE, 0x3F00_0000]
        );
        assert_eq!(
            one(VuArith::Min, VuSrc::Bc(0), XYZW, fs, ft),
            [0x3F00_0000, 0xC000_0000, 0x3F00_0000, 0xC080_0000]
        );
        // broadcast w (-1.0): max = (1, -1, 3, -1); mini = (-1, -2, -1, -4).
        assert_eq!(
            one(VuArith::Max, VuSrc::Bc(3), XYZW, fs, ft),
            [ONE, NONE, THREE, NONE]
        );
        assert_eq!(
            one(VuArith::Min, VuSrc::Bc(3), XYZW, fs, ft),
            [NONE, 0xC000_0000, NONE, 0xC080_0000]
        );
        // I = 2.0 (vf2 is not read): maxi = (2, 2, 3, 2); minii = (1, -2, 2, -4).
        for (op, want) in [
            (VuArith::Max, [TWO, TWO, THREE, TWO]),
            (VuArith::Min, [ONE, 0xC000_0000, TWO, 0xC080_0000]),
        ] {
            let mut c = Cpu::new(&[vu_op(op, VuSrc::I, false, XYZW, 3, 1, 0)]);
            setv(&mut c, 1, fs);
            setr(&mut c, VU0_I, TWO as u64);
            c.ok();
            assert_eq!(getv(&c, 3), want, "{op:?}");
        }
        // Dest mask: max.xw keeps y, z of vf3.
        assert_eq!(
            one(VuArith::Max, VuSrc::Vec, 0b1001, fs, ft),
            [ONE, JUNK[1], JUNK[2], NONE]
        );
    }

    #[test]
    fn vmtir_truncates_and_vmfir_sign_extends() {
        // vmtir vi3, vf1.<f>: low 16 bits of the lane.
        let v = [0x1234_5678, 0xFFFF_8001, 0xDEAD_BEEF, 0x0001_0000];
        for (f, want) in [(0u8, 0x5678u64), (1, 0x8001), (2, 0xBEEF), (3, 0)] {
            let mut c = Cpu::new(&[Op::VuMtir {
                it: 3,
                fs: 1,
                fsf: f,
            }]);
            setv(&mut c, 1, v);
            setr(&mut c, vi(3), 0x1111);
            c.ok();
            assert_eq!(getr(&c, vi(3)), want, "fsf {f}");
        }
        // vmtir vi0 is dropped (vi0's register slot aliases Q in the file).
        let mut c = Cpu::new(&[Op::VuMtir {
            it: 0,
            fs: 1,
            fsf: 0,
        }]);
        setv(&mut c, 1, v);
        setr(&mut c, VU0_Q, 0x4242);
        c.ok();
        assert_eq!(getr(&c, VU0_Q), 0x4242);
        // vmfir.xz vf2, vi4 with vi4 = 0x8001: x = z = 0xFFFF8001, y/w keep.
        let mut c = Cpu::new(&[Op::VuMfir {
            dest: 0b1010,
            ft: 2,
            is: 4,
        }]);
        setv(&mut c, 2, JUNK);
        setr(&mut c, vi(4), 0x8001);
        c.ok();
        assert_eq!(getv(&c, 2), [0xFFFF_8001, JUNK[1], 0xFFFF_8001, JUNK[3]]);
        // 0x7FFF stays positive; all four lanes.
        let mut c = Cpu::new(&[Op::VuMfir {
            dest: XYZW,
            ft: 2,
            is: 4,
        }]);
        setr(&mut c, vi(4), 0x7FFF);
        c.ok();
        assert_eq!(getv(&c, 2), [0x7FFF; 4]);
        // vmfir from vi0 gives 0 even if the aliased slot holds Q.
        let mut c = Cpu::new(&[Op::VuMfir {
            dest: XYZW,
            ft: 2,
            is: 0,
        }]);
        setv(&mut c, 2, JUNK);
        setr(&mut c, VU0_Q, 0x4242);
        c.ok();
        assert_eq!(getv(&c, 2), [0; 4]);
        // vmfir into vf0 is dropped.
        let mut c = Cpu::new(&[
            Op::VuMfir {
                dest: XYZW,
                ft: 0,
                is: 4,
            },
            vu_un(VuUnary::Move, XYZW, 2, 0),
        ]);
        setr(&mut c, vi(4), 0x1234);
        run(&mut c, 2);
        assert_eq!(getv(&c, 2), [0, 0, 0, ONE]);
    }

    fn ialu(op: VuIalu, a: u64, b: u64) -> u64 {
        let mut c = Cpu::new(&[vu_ialu(op, 1, 2, 3)]);
        setr(&mut c, vi(1), 0x7777);
        setr(&mut c, vi(2), a);
        setr(&mut c, vi(3), b);
        c.ok();
        getr(&c, vi(1))
    }
    fn iaddi(a: u64, imm: i8) -> u64 {
        let mut c = Cpu::new(&[Op::VuIaddi { it: 1, is: 2, imm }]);
        setr(&mut c, vi(2), a);
        c.ok();
        getr(&c, vi(1))
    }

    #[test]
    fn integer_alu_ops_wrap_at_16_bits() {
        assert_eq!(ialu(VuIalu::Add, 0x0001, 0x0002), 3);
        assert_eq!(ialu(VuIalu::Add, 0xFFFF, 0x0002), 0x0001); // wraps
        assert_eq!(ialu(VuIalu::Add, 0x8000, 0x8000), 0);
        assert_eq!(ialu(VuIalu::Sub, 0x0005, 0x0003), 2);
        assert_eq!(ialu(VuIalu::Sub, 0x0000, 0x0001), 0xFFFF); // wraps
        assert_eq!(ialu(VuIalu::And, 0xF0F0, 0x0FF0), 0x00F0);
        assert_eq!(ialu(VuIalu::Or, 0xF0F0, 0x0FF0), 0xFFF0);
        // viaddi: imm5 is signed (-16..15).
        assert_eq!(iaddi(0x0010, -16), 0);
        assert_eq!(iaddi(0x0000, -16), 0xFFF0);
        assert_eq!(iaddi(0x0010, 15), 0x1F);
        assert_eq!(iaddi(0xFFFF, 15), 0x000E);
        assert_eq!(iaddi(5, -3), 2);
    }

    #[test]
    fn vi0_reads_zero_and_ignores_writes() {
        // vi0 shares its register slot with Q in the register file; the
        // interpreter must special-case it. Q = 0x1234 must not leak.
        let mut c = Cpu::new(&[
            Op::VuIaddi {
                it: 1,
                is: 0,
                imm: 5,
            },
            vu_ialu(VuIalu::Add, 0, 1, 1),
            vu_ialu(VuIalu::Or, 2, 0, 0),
            Op::VuIaddi {
                it: 0,
                is: 1,
                imm: 7,
            },
        ]);
        setr(&mut c, VU0_Q, 0x1234);
        setr(&mut c, vi(2), 0x9999);
        run(&mut c, 4);
        assert_eq!(getr(&c, vi(1)), 5);
        assert_eq!(getr(&c, vi(2)), 0);
        assert_eq!(getr(&c, VU0_Q), 0x1234);
        // CFC2 $vi0 reads 0, CTC2 $vi0 is dropped.
        assert_eq!(cfc2(0, &[(VU0_Q, 0x1234)]), 0);
        let c = ctc2(0, 0xFFFF, &[(VU0_Q, 0x1234)]);
        assert_eq!(getr(&c, VU0_Q), 0x1234);
    }

    #[test]
    fn cfc2_reads_with_sign_extension() {
        // status 0x800 (bit 11) is a small positive value.
        assert_eq!(cfc2(16, &[(VU0_STATUS, 0x800)]), 0x800);
        assert_eq!(cfc2(17, &[(VU0_MAC, 0x1234)]), 0x1234);
        assert_eq!(cfc2(18, &[(VU0_CLIP, 0xAB_CDEF)]), 0xAB_CDEF);
        assert_eq!(cfc2(20, &[(VU0_R, 0x7F_FFFF)]), 0x7F_FFFF);
        // I and Q hold float patterns: sign-extended from bit 31 like CFC1.
        assert_eq!(cfc2(21, &[(VU0_I, 0xBF80_0000)]), 0xFFFF_FFFF_BF80_0000);
        assert_eq!(cfc2(22, &[(VU0_Q, 0x3F80_0000)]), 0x3F80_0000);
        // vi registers read zero-extended (16 bits).
        assert_eq!(cfc2(3, &[(vi(3), 0x8001)]), 0x8001);
        assert_eq!(cfc2(15, &[(vi(15), 0xFFFF)]), 0xFFFF);
        // Other control registers read 0 here (19/24 are constants, D93).
        for rd in [23u8, 25, 26, 27, 28, 29, 30, 31] {
            assert_eq!(cfc2(rd, &[]), 0, "rd {rd}");
        }
    }

    #[test]
    fn ctc2_writes_masked_values() {
        // Status: only bits 6..11 (the sticky flags) are written; bits 0..5 keep.
        let c = ctc2(16, 0xFFFF_FFFF, &[(VU0_STATUS, 0x15)]);
        assert_eq!(getr(&c, VU0_STATUS), 0xFD5);
        let c = ctc2(16, 0x0000_003F, &[(VU0_STATUS, 0xFC0 | 0x2A)]);
        assert_eq!(getr(&c, VU0_STATUS), 0x2A);
        // The MAC flag is read-only.
        let c = ctc2(17, 0xFFFF, &[(VU0_MAC, 0x1234)]);
        assert_eq!(getr(&c, VU0_MAC), 0x1234);
        // Clip is 24 bits, R is 23 bits, I and Q are full words.
        let c = ctc2(18, 0xFFFF_FFFF, &[]);
        assert_eq!(getr(&c, VU0_CLIP), 0xFF_FFFF);
        let c = ctc2(20, 0xFFFF_FFFF, &[]);
        assert_eq!(getr(&c, VU0_R), 0x7F_FFFF);
        let c = ctc2(21, 0xFFFF_FFFF_BF80_0000, &[]);
        assert_eq!(getr(&c, VU0_I), 0xBF80_0000);
        let c = ctc2(22, 0x4000_0000, &[]);
        assert_eq!(getr(&c, VU0_Q), 0x4000_0000);
        // vi: low 16 bits.
        let c = ctc2(3, 0x1234_5678, &[]);
        assert_eq!(getr(&c, vi(3)), 0x5678);
        // Unmapped registers (19, 23..30) ignore writes: only pc/npc change.
        for rd in [19u8, 23, 25, 30] {
            let c = ctc2(rd, 0xFFFF_FFFF, &[]);
            let mut fresh = Cpu::new(&[Op::Ctc2 {
                rt: A0,
                rd,
                il: false,
            }]);
            fresh.set(A0, 0xFFFF_FFFF);
            for r in 0..c.st.regs.len() {
                if r == pc_port_arch_mips::PC.0 as usize
                    || r == pc_port_arch_mips::NPC.0 as usize
                    || r == pc_port_arch_mips::CLK.0 as usize
                {
                    continue;
                }
                assert_eq!(c.st.regs[r], fresh.st.regs[r], "rd {rd} reg {r}");
            }
        }
    }

    #[test]
    fn microprogram_starts_trap_with_state_unchanged() {
        // VCALLMS / VCALLMSR / CTC2 $vi31 (CMSAR1) would start VU microcode.
        let mut c = Cpu::new(&[Op::VuCallms { imm: 0x24 }]);
        setv(&mut c, 1, [ONE; 4]);
        setr(&mut c, vi(15), 0x40);
        c.traps(TRAP_VU);
        let mut c = Cpu::new(&[Op::VuCallmsr]);
        c.traps(TRAP_VU);
        let mut c = Cpu::new(&[Op::Ctc2 {
            rt: A0,
            rd: 31,
            il: false,
        }]);
        c.set(A0, 0x1234);
        c.traps(TRAP_VU);
        assert_eq!(TRAP_VU, 0x102);
    }

    // ---- VU0 data memory and R ops (D93): values written out by hand ----
    const VM: usize = 0x4000; // VU0 memory 0x1100_4000 in the 64 KiB test memory
    fn vmem(op: VuMemOp, dest: u8, vf: u8, vi_: u8) -> Op {
        Op::VuMem {
            op,
            dest,
            vf,
            vi: vi_,
        }
    }
    fn put_q(c: &mut Cpu, qw: usize, v: [u32; 4]) {
        for (i, x) in v.iter().enumerate() {
            c.st.mem[VM + qw * 16 + i * 4..][..4].copy_from_slice(&x.to_le_bytes());
        }
    }
    fn get_q(c: &Cpu, qw: usize) -> [u32; 4] {
        let mut o = [0u32; 4];
        for (i, x) in o.iter_mut().enumerate() {
            *x = u32::from_le_bytes(c.st.mem[VM + qw * 16 + i * 4..][..4].try_into().unwrap());
        }
        o
    }

    #[test]
    fn viswr_stores_zero_extended_into_every_selected_word() {
        let mut c = Cpu::new(&[vmem(VuMemOp::Iswr, 0b1010, 1, 2)]); // .xz
        setr(&mut c, vi(1), 0xBEEF);
        setr(&mut c, vi(2), 3);
        put_q(&mut c, 3, JUNK);
        c.ok();
        assert_eq!(get_q(&c, 3), [0xBEEF, 0xDEAD_0002, 0xBEEF, 0xDEAD_0004]);
        assert_eq!(getr(&c, vi(2)), 3);
    }

    #[test]
    fn vilwr_reads_low_half_of_first_selected_word() {
        // x word 0xAAAA0001, y 0xBBBB0002, z 0xCCCC1234, w 0xDDDD0003.
        for (dest, want) in [
            (0b1000u8, 0x0001u64), // .x
            (0b0100, 0x0002),      // .y
            (0b0011, 0x1234),      // .zw -> z is first
            (0b0001, 0x0003),      // .w
        ] {
            let mut c = Cpu::new(&[vmem(VuMemOp::Ilwr, dest, 1, 2)]);
            setr(&mut c, vi(1), 0x7777);
            setr(&mut c, vi(2), 5);
            put_q(
                &mut c,
                5,
                [0xAAAA_0001, 0xBBBB_0002, 0xCCCC_1234, 0xDDDD_0003],
            );
            c.ok();
            assert_eq!(getr(&c, vi(1)), want, "dest {dest:#b}");
        }
        // dest = 0 selects nothing: vi keeps its value. vi0 target is dropped.
        let mut c = Cpu::new(&[vmem(VuMemOp::Ilwr, 0, 1, 2), vmem(VuMemOp::Ilwr, 0xF, 0, 2)]);
        setr(&mut c, vi(1), 0x7777);
        setr(&mut c, vi(2), 5);
        run(&mut c, 2);
        assert_eq!(getr(&c, vi(1)), 0x7777);
    }

    #[test]
    fn vu0_memory_address_wraps_in_4k() {
        // vi = 0x401 -> (0x401 * 16) & 0xFFF = 0x10 = qword 1.
        let mut c = Cpu::new(&[vmem(VuMemOp::Lqi, 0xF, 1, 2)]);
        setr(&mut c, vi(2), 0x401);
        put_q(&mut c, 1, [1, 2, 3, 4]);
        c.ok();
        assert_eq!(getv(&c, 1), [1, 2, 3, 4]);
        assert_eq!(getr(&c, vi(2)), 0x402);
    }

    #[test]
    fn vlqi_loads_selected_fields_then_increments() {
        let mut c = Cpu::new(&[
            vmem(VuMemOp::Lqi, 0b1001, 1, 2), // .xw
            vmem(VuMemOp::Lqi, 0xF, 0, 3),    // vf0 target: write ignored, vi3 still ++
            vmem(VuMemOp::Lqi, 0xF, 4, 0),    // is = 0: reads qword 0, vi0 unchanged
        ]);
        setv(&mut c, 1, JUNK);
        setr(&mut c, vi(2), 7);
        setr(&mut c, vi(3), 0xFFFF);
        put_q(&mut c, 7, [10, 11, 12, 13]);
        put_q(&mut c, 0, [20, 21, 22, 23]);
        c.ok();
        assert_eq!(getv(&c, 1), [10, 0xDEAD_0002, 0xDEAD_0003, 13]);
        assert_eq!(getr(&c, vi(2)), 8);
        c.ok();
        assert_eq!(getr(&c, vi(3)), 0); // 16-bit wrap
        c.ok();
        assert_eq!(getv(&c, 4), [20, 21, 22, 23]);
    }

    #[test]
    fn vsqi_stores_selected_fields_then_increments() {
        let mut c = Cpu::new(&[
            vmem(VuMemOp::Sqi, 0b0110, 1, 2), // .yz
            vmem(VuMemOp::Sqi, 0xF, 1, 0),    // it = 0: stores at qword 0, no increment
        ]);
        setv(&mut c, 1, [1, 2, 3, 4]);
        setr(&mut c, vi(2), 9);
        put_q(&mut c, 9, JUNK);
        c.ok();
        assert_eq!(get_q(&c, 9), [0xDEAD_0001, 2, 3, 0xDEAD_0004]);
        assert_eq!(getr(&c, vi(2)), 10);
        c.ok();
        assert_eq!(get_q(&c, 0), [1, 2, 3, 4]);
    }

    #[test]
    fn vlqd_vsqd_pre_decrement() {
        let mut c = Cpu::new(&[
            vmem(VuMemOp::Lqd, 0xF, 1, 2),
            vmem(VuMemOp::Sqd, 0b1000, 1, 2), // .x
            vmem(VuMemOp::Lqd, 0xF, 3, 0),    // is = 0: reads qword 0, never changes
        ]);
        setr(&mut c, vi(2), 4);
        put_q(&mut c, 3, [5, 6, 7, 8]);
        put_q(&mut c, 2, JUNK);
        put_q(&mut c, 0, [9, 9, 9, 9]);
        c.ok();
        assert_eq!(getv(&c, 1), [5, 6, 7, 8]); // qword 3, not 4
        assert_eq!(getr(&c, vi(2)), 3);
        c.ok(); // vi2 -> 2, store x of vf1 (= 5) into qword 2
        assert_eq!(getr(&c, vi(2)), 2);
        assert_eq!(get_q(&c, 2), [5, 0xDEAD_0002, 0xDEAD_0003, 0xDEAD_0004]);
        c.ok();
        assert_eq!(getv(&c, 3), [9, 9, 9, 9]);
    }

    #[test]
    fn r_ops() {
        use pc_port_arch_mips::isa::VuROp;
        let r = |op, dest, ft, fs, fsf| Op::VuR {
            op,
            dest,
            ft,
            fs,
            fsf,
        };
        // vrinit R, vf1.y: only the low 23 bits count.
        let mut c = Cpu::new(&[r(VuROp::Init, 0, 0, 1, 1)]);
        setv(&mut c, 1, [0, 0xFFFF_FFFF, 0, 0]);
        c.ok();
        assert_eq!(getr(&c, VU0_R), 0x7F_FFFF);
        // vrxor R, vf1.z: R = 0x7FFFFF ^ 0x0000FF = 0x7FFF00.
        let mut c = Cpu::new(&[r(VuROp::Xor, 0, 0, 1, 2)]);
        setv(&mut c, 1, [0, 0, 0xFF00_00FF, 0]);
        setr(&mut c, VU0_R, 0x7F_FFFF);
        c.ok();
        assert_eq!(getr(&c, VU0_R), 0x7F_FF00);
        // vrget.xw vf2: 1.0 | R in x and w only.
        let mut c = Cpu::new(&[r(VuROp::Get, 0b1001, 2, 0, 0)]);
        setv(&mut c, 2, JUNK);
        setr(&mut c, VU0_R, 0x12_3456);
        c.ok();
        assert_eq!(
            getv(&c, 2),
            [0x3F92_3456, 0xDEAD_0002, 0xDEAD_0003, 0x3F92_3456]
        );
        // vrnext: new bit0 = bit4 ^ bit22; R = (R << 1 | bit0) & 0x7FFFFF.
        for (old, new) in [
            (1u64, 2u64),
            (0x10, 0x21),
            (0x40_0000, 1),
            (0x40_0010, 0x20),
        ] {
            let mut c = Cpu::new(&[r(VuROp::Next, 0xF, 2, 0, 0)]);
            setr(&mut c, VU0_R, old);
            c.ok();
            assert_eq!(getr(&c, VU0_R), new, "R {old:#x}");
            assert_eq!(getv(&c, 2), [0x3F80_0000 | new as u32; 4]);
        }
    }
}

/// EI sets and DI clears Status.EIE (bit 16) and nothing else (D119), so a
/// library's "DI, then spin until EIE reads 0" loop ends.
#[test]
fn ei_di_toggle_status_eie() {
    use pc_port_arch_mips::{cop0, COP0_STATUS, STATUS_EIE};
    let mut c = Cpu::new(&[
        Op::Di,
        Op::Mfc0 {
            rt: V0,
            rd: COP0_STATUS,
        },
        Op::Ei,
        Op::Mfc0 {
            rt: T0,
            rd: COP0_STATUS,
        },
        Op::Ei,
    ]);
    let st = |c: &Cpu| c.st.regs[cop0(COP0_STATUS).0 as usize] as u32;
    c.st.regs[cop0(COP0_STATUS).0 as usize] = 0x7003_0C11;
    c.ok();
    assert_eq!(st(&c), 0x7002_0C11);
    c.ok();
    assert_eq!(c.r(V0) as u32 & STATUS_EIE, 0);
    c.ok();
    assert_eq!(st(&c), 0x7003_0C11);
    c.ok();
    assert_eq!(c.r(T0) as u32 & STATUS_EIE, STATUS_EIE);
    c.ok();
    assert_eq!(st(&c), 0x7003_0C11, "EI twice keeps the other bits");
}
