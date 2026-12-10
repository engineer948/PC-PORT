// SPDX-License-Identifier: GPL-3.0-or-later
//! MMI part 2 (D66): raw-word decode table, known-value semantics through the
//! interpreter (expectations written by hand from the D66 spec), and property
//! tests against independent byte/halfword/word-array models.

mod common;

use common::*;
use pc_port_arch_mips::gpr_hi;
use pc_port_arch_mips::isa::*;
use pc_port_arch_mips::mmi2::{Philo, Pperm, Pshift};
use pc_port_arch_mips::{HI, HI1, LO, LO1, SA};
use pc_port_ir::RegId;

// ------------------------------------------------------------- lane helpers

fn w4(w: [u32; 4]) -> u128 {
    (0..4).fold(0u128, |a, i| a | (w[i] as u128) << (32 * i))
}
fn h8(h: [u16; 8]) -> u128 {
    (0..8).fold(0u128, |a, i| a | (h[i] as u128) << (16 * i))
}
fn b16(b: [u8; 16]) -> u128 {
    (0..16).fold(0u128, |a, i| a | (b[i] as u128) << (8 * i))
}
fn to_w4(v: u128) -> [u32; 4] {
    std::array::from_fn(|i| (v >> (32 * i)) as u32)
}
fn to_h8(v: u128) -> [u16; 8] {
    std::array::from_fn(|i| (v >> (16 * i)) as u16)
}
fn to_b16(v: u128) -> [u8; 16] {
    std::array::from_fn(|i| (v >> (8 * i)) as u8)
}
fn lo64(v: u128) -> u64 {
    v as u64
}
fn hi64(v: u128) -> u64 {
    (v >> 64) as u64
}
fn sx(w: u32) -> u64 {
    w as i32 as i64 as u64
}
/// A 128-bit value from its two 64-bit halves (pipe 0, pipe 1).
fn pair(p0: u64, p1: u64) -> u128 {
    p0 as u128 | (p1 as u128) << 64
}

fn hi_of(c: &Cpu, r: u8) -> u64 {
    c.st.regs[gpr_hi(r).0 as usize]
}
fn set_hi(c: &mut Cpu, r: u8, v: u64) {
    c.st.regs[gpr_hi(r).0 as usize] = v;
}
fn get128(c: &Cpu, r: u8) -> u128 {
    pair(c.r(r), hi_of(c, r))
}
fn set128(c: &mut Cpu, r: u8, v: u128) {
    c.set(r, lo64(v));
    set_hi(c, r, hi64(v));
}
fn reg(c: &Cpu, r: RegId) -> u64 {
    c.st.regs[r.0 as usize]
}

// ------------------------------------------------------------ raw words

/// word = 0x70000000 | rs<<21 | rt<<16 | rd<<11 | sub<<6 | funct.
const fn mmi_word(rs: u32, rt: u32, rd: u32, sub: u32, funct: u32) -> u32 {
    0x7000_0000 | rs << 21 | rt << 16 | rd << 11 | sub << 6 | funct
}
/// rd = v0 (2), rs = a0 (4), rt = a1 (5), the given sub-op and funct.
const fn r3(funct: u32, sub: u32) -> u32 {
    mmi_word(4, 5, 2, sub, funct)
}

const MMI0: u32 = 0x08;
const MMI1: u32 = 0x28;
const MMI2: u32 = 0x09;
const MMI3: u32 = 0x29;

/// (word, op kind as Debug name, expected mnemonic).
const RAW: &[(u32, &str, &str)] = &[
    (r3(MMI0, 0x12), "Pextlw", "pextlw"),
    (r3(MMI0, 0x13), "Ppacw", "ppacw"),
    (r3(MMI0, 0x16), "Pextlh", "pextlh"),
    (r3(MMI0, 0x17), "Ppach", "ppach"),
    (r3(MMI0, 0x1A), "Pextlb", "pextlb"),
    (r3(MMI0, 0x1B), "Ppacb", "ppacb"),
    (r3(MMI0, 0x1E), "Pext5", "pext5"),
    (r3(MMI0, 0x1F), "Ppac5", "ppac5"),
    (r3(MMI1, 0x01), "Pabsw", "pabsw"),
    (r3(MMI1, 0x04), "Padsbh", "padsbh"),
    (r3(MMI1, 0x05), "Pabsh", "pabsh"),
    (r3(MMI1, 0x12), "Pextuw", "pextuw"),
    (r3(MMI1, 0x16), "Pextuh", "pextuh"),
    (r3(MMI1, 0x1A), "Pextub", "pextub"),
    (r3(MMI1, 0x1B), "Qfsrv", "qfsrv"),
    (r3(MMI2, 0x00), "Pmaddw", "pmaddw"),
    (r3(MMI2, 0x02), "Psllvw", "psllvw"),
    (r3(MMI2, 0x03), "Psrlvw", "psrlvw"),
    (r3(MMI2, 0x04), "Pmsubw", "pmsubw"),
    (r3(MMI2, 0x08), "Pmfhi", "pmfhi"),
    (r3(MMI2, 0x09), "Pmflo", "pmflo"),
    (r3(MMI2, 0x0A), "Pinth", "pinth"),
    (r3(MMI2, 0x0C), "Pmultw", "pmultw"),
    (r3(MMI2, 0x0D), "Pdivw", "pdivw"),
    (r3(MMI2, 0x0E), "Pcpyld", "pcpyld"),
    (r3(MMI2, 0x10), "Pmaddh", "pmaddh"),
    (r3(MMI2, 0x11), "Phmadh", "phmadh"),
    (r3(MMI2, 0x14), "Pmsubh", "pmsubh"),
    (r3(MMI2, 0x15), "Phmsbh", "phmsbh"),
    (r3(MMI2, 0x1A), "Pexeh", "pexeh"),
    (r3(MMI2, 0x1B), "Prevh", "prevh"),
    (r3(MMI2, 0x1C), "Pmulth", "pmulth"),
    (r3(MMI2, 0x1D), "Pdivbw", "pdivbw"),
    (r3(MMI2, 0x1E), "Pexew", "pexew"),
    (r3(MMI2, 0x1F), "Prot3w", "prot3w"),
    (r3(MMI3, 0x00), "Pmadduw", "pmadduw"),
    (r3(MMI3, 0x03), "Psravw", "psravw"),
    (r3(MMI3, 0x08), "Pmthi", "pmthi"),
    (r3(MMI3, 0x09), "Pmtlo", "pmtlo"),
    (r3(MMI3, 0x0A), "Pinteh", "pinteh"),
    (r3(MMI3, 0x0C), "Pmultuw", "pmultuw"),
    (r3(MMI3, 0x0D), "Pdivuw", "pdivuw"),
    (r3(MMI3, 0x0E), "Pcpyud", "pcpyud"),
    (r3(MMI3, 0x1A), "Pexch", "pexch"),
    (r3(MMI3, 0x1B), "Pcpyh", "pcpyh"),
    (r3(MMI3, 0x1E), "Pexcw", "pexcw"),
    // Pipeline-1 multiply/divide: plain MMI funct, sa = 0.
    (r3(0x18, 0), "Mult1", "mult1"),
    (r3(0x19, 0), "Multu1", "multu1"),
    (r3(0x1A, 0), "Div1", "div1"),
    (r3(0x1B, 0), "Divu1", "divu1"),
    (r3(0x20, 0), "Madd1", "madd1"),
    (r3(0x21, 0), "Maddu1", "maddu1"),
    // Immediate shifts: rs = 0, rt = a1, rd = v0, sa = 3.
    (mmi_word(0, 5, 2, 3, 0x34), "Psllh", "psllh"),
    (mmi_word(0, 5, 2, 3, 0x36), "Psrlh", "psrlh"),
    (mmi_word(0, 5, 2, 3, 0x37), "Psrah", "psrah"),
    (mmi_word(0, 5, 2, 3, 0x3C), "Psllw", "psllw"),
    (mmi_word(0, 5, 2, 3, 0x3E), "Psrlw", "psrlw"),
    (mmi_word(0, 5, 2, 3, 0x3F), "Psraw", "psraw"),
    // PMFHL: rd = v0, sa = fmt.
    (mmi_word(0, 0, 2, 2, 0x30), "Pmfhl2", "pmfhl.slw"),
    (mmi_word(0, 0, 2, 4, 0x30), "Pmfhl4", "pmfhl.sh"),
    // SPECIAL mfsa/mtsa, REGIMM mtsab/mtsah.
    (2 << 11 | 0x28, "Mfsa", "mfsa"),
    (4 << 21 | 0x29, "Mtsa", "mtsa"),
    (0x0400_0000 | 4 << 21 | 0x18 << 16 | 5, "Mtsab", "mtsab"),
    (0x0400_0000 | 4 << 21 | 0x19 << 16 | 5, "Mtsah", "mtsah"),
];

fn kind(op: &Op) -> String {
    match op {
        Op::Pperm { op, .. } => format!("{op:?}"),
        Op::Pshift { op, .. } => format!("{op:?}"),
        Op::Philo { op, .. } => format!("{op:?}"),
        Op::Qfsrv { .. } => "Qfsrv".into(),
        Op::Mul { op, .. } => format!("{op:?}"),
        Op::Div { op, .. } => format!("{op:?}"),
        Op::Pmfhl { fmt, .. } => format!("Pmfhl{fmt}"),
        Op::Mfsa { .. } => "Mfsa".into(),
        Op::Mtsa { .. } => "Mtsa".into(),
        Op::Mtsab { .. } => "Mtsab".into(),
        Op::Mtsah { .. } => "Mtsah".into(),
        other => format!("OTHER {other:?}"),
    }
}

#[test]
fn raw_words_decode_and_disassemble() {
    // 46 three-operand ops + 6 pipe-1 + 6 shifts + 2 pmfhl + 4 SA ops.
    assert_eq!(RAW.len(), 46 + 6 + 6 + 2 + 4);
    let mut kinds: Vec<_> = RAW.iter().map(|r| r.1).collect();
    kinds.sort();
    kinds.dedup();
    assert_eq!(kinds.len(), RAW.len(), "every entry is a distinct op");
    for &(w, name, mnem) in RAW {
        let op = decode(w);
        assert_eq!(kind(&op), name, "{w:#010x}");
        let text = disasm(&op, 0x1000);
        assert_eq!(
            text.split_whitespace().next(),
            Some(mnem),
            "{w:#010x}: {text}"
        );
    }
}

#[test]
fn raw_register_fields() {
    let sh = |op: Op| match op {
        Op::Pshift { op, rd, rt, sa } => (format!("{op:?}"), rd, rt, sa),
        o => panic!("{o:?}"),
    };
    assert_eq!(
        sh(decode(mmi_word(0, 5, 2, 3, 0x34))),
        ("Psllh".into(), 2, 5, 3)
    );
    assert_eq!(
        sh(decode(mmi_word(0, 5, 2, 31, 0x3F))),
        ("Psraw".into(), 2, 5, 31)
    );
    assert_eq!(
        decode(r3(MMI0, 0x12)),
        Op::Pperm {
            op: Pperm::Pextlw,
            rd: 2,
            rs: 4,
            rt: 5
        }
    );
    // different register numbers: rs=1 rt=2 rd=3 (pextuw)
    assert_eq!(
        decode(mmi_word(1, 2, 3, 0x12, MMI1)),
        Op::Pperm {
            op: Pperm::Pextuw,
            rd: 3,
            rs: 1,
            rt: 2
        }
    );
    assert_eq!(
        decode(r3(MMI1, 0x1B)),
        Op::Qfsrv {
            rd: 2,
            rs: 4,
            rt: 5
        }
    );
    assert_eq!(decode(2 << 11 | 0x28), Op::Mfsa { rd: 2 });
    assert_eq!(decode(4 << 21 | 0x29), Op::Mtsa { rs: 4 });
    assert_eq!(
        decode(0x0400_0000 | 4 << 21 | 0x18 << 16 | 0xFFF5),
        Op::Mtsab { rs: 4, imm: 0xFFF5 }
    );
    assert_eq!(
        decode(0x0400_0000 | 4 << 21 | 0x19 << 16 | 7),
        Op::Mtsah { rs: 4, imm: 7 }
    );
    assert_eq!(
        decode(mmi_word(0, 0, 2, 2, 0x30)),
        Op::Pmfhl { rd: 2, fmt: 2 }
    );
    assert_eq!(
        decode(mmi_word(0, 0, 2, 4, 0x30)),
        Op::Pmfhl { rd: 2, fmt: 4 }
    );
    match decode(r3(0x18, 0)) {
        Op::Mul { op, rd, rs, rt } => {
            assert_eq!((format!("{op:?}"), rd, rs, rt), ("Mult1".into(), 2, 4, 5))
        }
        o => panic!("{o:?}"),
    }
    match decode(r3(0x1A, 0)) {
        Op::Div { op, rs, rt } => assert_eq!((format!("{op:?}"), rs, rt), ("Div1".into(), 4, 5)),
        o => panic!("{o:?}"),
    }
    match decode(r3(MMI2, 0x08)) {
        Op::Philo { op, rd, .. } => assert_eq!((op, rd), (Philo::Pmfhi, 2)),
        o => panic!("{o:?}"),
    }
    match decode(r3(MMI3, 0x08)) {
        Op::Philo { op, rs, .. } => assert_eq!((op, rs), (Philo::Pmthi, 4)),
        o => panic!("{o:?}"),
    }
    assert_eq!(
        decode(r3(MMI2, 0x0C)),
        Op::Philo {
            op: Philo::Pmultw,
            rd: 2,
            rs: 4,
            rt: 5
        }
    );
}

#[test]
fn disassembly_text_is_pinned() {
    let d = |w: u32| disasm(&decode(w), 0x1000);
    assert_eq!(d(r3(MMI0, 0x12)), "pextlw v0, a0, a1");
    assert_eq!(d(r3(MMI1, 0x1B)), "qfsrv v0, a0, a1");
    assert_eq!(d(r3(MMI3, 0x1B)), "pcpyh v0, a1");
    assert_eq!(d(mmi_word(0, 5, 2, 3, 0x34)), "psllh v0, a1, 3");
    assert_eq!(d(mmi_word(0, 0, 2, 2, 0x30)), "pmfhl.slw v0");
    assert_eq!(d(mmi_word(0, 0, 2, 4, 0x30)), "pmfhl.sh v0");
    assert_eq!(d(2 << 11 | 0x28), "mfsa v0");
    assert_eq!(d(4 << 21 | 0x29), "mtsa a0");
    assert_eq!(d(0x0400_0000 | 4 << 21 | 0x18 << 16 | 5), "mtsab a0, 0x5");
    assert_eq!(d(r3(0x18, 0)), "mult1 v0, a0, a1");
    assert_eq!(d(r3(0x1A, 0)), "div1 a0, a1");
    assert_eq!(d(r3(MMI2, 0x0C)), "pmultw v0, a0, a1");
    assert_eq!(d(r3(MMI2, 0x08)), "pmfhi v0");
    assert_eq!(d(r3(MMI3, 0x09)), "pmtlo a0");
    assert_eq!(d(r3(MMI2, 0x0D)), "pdivw a0, a1");
}

// -------------------------------------------------------- runners

const RS_W: [u32; 4] = [0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444];
const RT_W: [u32; 4] = [0x5555_5555, 0x6666_6666, 0x7777_7777, 0x8888_8888];
const RS_H: [u16; 8] = [
    0x1101, 0x1202, 0x1303, 0x1404, 0x1505, 0x1606, 0x1707, 0x1808,
];
const RT_H: [u16; 8] = [
    0x2101, 0x2202, 0x2303, 0x2404, 0x2505, 0x2606, 0x2707, 0x2808,
];
const RS_B: [u8; 16] = [
    0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D, 0x1E, 0x1F,
];
const RT_B: [u8; 16] = [
    0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x2B, 0x2C, 0x2D, 0x2E, 0x2F,
];

fn run_perm(op: Pperm, a: u128, b: u128) -> u128 {
    let mut c = Cpu::new(&[Op::Pperm {
        op,
        rd: V0,
        rs: A0,
        rt: A1,
    }]);
    set128(&mut c, A0, a);
    set128(&mut c, A1, b);
    c.ok();
    assert_eq!(get128(&c, A0), a, "{op:?} clobbered rs");
    assert_eq!(get128(&c, A1), b, "{op:?} clobbered rt");
    get128(&c, V0)
}

#[test]
fn permutes_word_lanes() {
    let (a, b) = (w4(RS_W), w4(RT_W));
    let t = |op, want: [u32; 4]| assert_eq!(run_perm(op, a, b), w4(want), "{op:?}");
    use Pperm::*;
    t(Pextlw, [0x5555_5555, 0x1111_1111, 0x6666_6666, 0x2222_2222]);
    t(Pextuw, [0x7777_7777, 0x3333_3333, 0x8888_8888, 0x4444_4444]);
    t(Ppacw, [0x5555_5555, 0x7777_7777, 0x1111_1111, 0x3333_3333]);
    t(Pcpyld, [0x5555_5555, 0x6666_6666, 0x1111_1111, 0x2222_2222]);
    t(Pcpyud, [0x3333_3333, 0x4444_4444, 0x7777_7777, 0x8888_8888]);
    // unary (rt only)
    t(Pexcw, [0x5555_5555, 0x7777_7777, 0x6666_6666, 0x8888_8888]);
    t(Pexew, [0x7777_7777, 0x6666_6666, 0x5555_5555, 0x8888_8888]);
    t(Prot3w, [0x6666_6666, 0x7777_7777, 0x5555_5555, 0x8888_8888]);
}

#[test]
fn permutes_halfword_lanes() {
    let (a, b) = (h8(RS_H), h8(RT_H));
    let t = |op, want: [u16; 8]| assert_eq!(run_perm(op, a, b), h8(want), "{op:?}");
    use Pperm::*;
    t(
        Pextlh,
        [
            0x2101, 0x1101, 0x2202, 0x1202, 0x2303, 0x1303, 0x2404, 0x1404,
        ],
    );
    t(
        Pextuh,
        [
            0x2505, 0x1505, 0x2606, 0x1606, 0x2707, 0x1707, 0x2808, 0x1808,
        ],
    );
    t(
        Ppach,
        [
            0x2101, 0x2303, 0x2505, 0x2707, 0x1101, 0x1303, 0x1505, 0x1707,
        ],
    );
    t(
        Pinth,
        [
            0x2101, 0x1505, 0x2202, 0x1606, 0x2303, 0x1707, 0x2404, 0x1808,
        ],
    );
    t(
        Pinteh,
        [
            0x2101, 0x1101, 0x2303, 0x1303, 0x2505, 0x1505, 0x2707, 0x1707,
        ],
    );
    t(
        Pcpyh,
        [
            0x2101, 0x2101, 0x2101, 0x2101, 0x2505, 0x2505, 0x2505, 0x2505,
        ],
    );
    t(
        Pexch,
        [
            0x2101, 0x2303, 0x2202, 0x2404, 0x2505, 0x2707, 0x2606, 0x2808,
        ],
    );
    t(
        Pexeh,
        [
            0x2303, 0x2202, 0x2101, 0x2404, 0x2707, 0x2606, 0x2505, 0x2808,
        ],
    );
    t(
        Prevh,
        [
            0x2404, 0x2303, 0x2202, 0x2101, 0x2808, 0x2707, 0x2606, 0x2505,
        ],
    );
}

#[test]
fn permutes_byte_lanes() {
    let (a, b) = (b16(RS_B), b16(RT_B));
    use Pperm::*;
    assert_eq!(
        run_perm(Pextlb, a, b),
        b16([
            0x20, 0x10, 0x21, 0x11, 0x22, 0x12, 0x23, 0x13, 0x24, 0x14, 0x25, 0x15, 0x26, 0x16,
            0x27, 0x17
        ])
    );
    assert_eq!(
        run_perm(Pextub, a, b),
        b16([
            0x28, 0x18, 0x29, 0x19, 0x2A, 0x1A, 0x2B, 0x1B, 0x2C, 0x1C, 0x2D, 0x1D, 0x2E, 0x1E,
            0x2F, 0x1F
        ])
    );
    assert_eq!(
        run_perm(Ppacb, a, b),
        b16([
            0x20, 0x22, 0x24, 0x26, 0x28, 0x2A, 0x2C, 0x2E, 0x10, 0x12, 0x14, 0x16, 0x18, 0x1A,
            0x1C, 0x1E
        ])
    );
}

#[test]
fn pext5_ppac5_known_and_round_trip() {
    use Pperm::*;
    let rt = w4([0xABCD, 0x8000, 0x7FFF, 0x0001]);
    let want = w4([0x8050_F068, 0x8000_0000, 0x00F8_F8F8, 0x0000_0008]);
    assert_eq!(run_perm(Pext5, 0xDEAD, rt), want);
    // ppac5 ignores the low 3 bits of each 8-bit channel and bits 30:24.
    assert_eq!(
        run_perm(
            Ppac5,
            0xDEAD,
            w4([0xFF50_F06F, 0x8000_0000, 0x00F8_F8F8, 0x0000_0008])
        ),
        w4([0xABCD, 0x8000, 0x7FFF, 0x0001])
    );
    // Round trip: ppac5(pext5(x)) = x for 16-bit words.
    let x = w4([0x1234, 0xFEDC, 0x0F0F, 0xA5A5]);
    let e = run_perm(Pext5, 0, x);
    assert_eq!(run_perm(Ppac5, 0, e), x);
}

#[test]
fn abs_and_padsbh() {
    use Pperm::*;
    let rt = w4([0x8000_0000, 0xFFFF_FFFE, 5, 0x8000_0001]);
    assert_eq!(run_perm(Pabsw, 0, rt), w4([0x7FFF_FFFF, 2, 5, 0x7FFF_FFFF]));
    let rt = h8([0x8000, 0xFFFF, 0x0001, 0x7FFF, 0xFFFE, 0x8001, 0, 0x1234]);
    assert_eq!(
        run_perm(Pabsh, 0, rt),
        h8([0x7FFF, 1, 1, 0x7FFF, 2, 0x7FFF, 0, 0x1234])
    );
    let rs = h8([0, 20, 30, 40, 0xFFFF, 60, 70, 80]);
    let rt = h8([1, 2, 3, 4, 2, 6, 7, 8]);
    assert_eq!(
        run_perm(Padsbh, rs, rt),
        h8([0xFFFF, 18, 27, 36, 1, 66, 77, 88])
    );
}

#[test]
fn variable_word_shifts() {
    use Pperm::*;
    // Amount comes from rs word 0 / word 2 (& 31); value from rt word 0 / 2.
    let rs = w4([35, 0xDEAD_BEEF, 4, 0xCAFE_F00D]);
    let rt = w4([0x1000_0001, 0x1111_1111, 0x0000_00F1, 0x2222_2222]);
    // 35 & 31 = 3: 0x10000001 << 3 = 0x80000008 -> sign-extended
    let r = run_perm(Psllvw, rs, rt);
    assert_eq!(lo64(r), 0xFFFF_FFFF_8000_0008);
    assert_eq!(hi64(r), 0xF10);
    let rs = w4([36, 7, 32, 7]);
    let rt = w4([0x8000_0010, 0, 0x8000_0000, 0]);
    // srlv: 0x80000010 >> 4 = 0x08000001; shift 32 -> 0: sign-extends 0x80000000
    let r = run_perm(Psrlvw, rs, rt);
    assert_eq!(lo64(r), 0x0800_0001);
    assert_eq!(hi64(r), 0xFFFF_FFFF_8000_0000);
    let rs = w4([36, 7, 1, 7]);
    let rt = w4([0x8000_0010, 0, 0x4000_0000, 0]);
    let r = run_perm(Psravw, rs, rt);
    assert_eq!(lo64(r), 0xFFFF_FFFF_F800_0001);
    assert_eq!(hi64(r), 0x2000_0000);
}

// --------------------------------------------------------- imm shifts

fn run_shift(op: Pshift, rt: u128, sa: u8) -> u128 {
    let mut c = Cpu::new(&[Op::Pshift {
        op,
        rd: V0,
        rt: A1,
        sa,
    }]);
    set128(&mut c, A1, rt);
    c.ok();
    assert_eq!(get128(&c, A1), rt);
    get128(&c, V0)
}

#[test]
fn immediate_shifts() {
    use Pshift::*;
    let h = h8(RT_H);
    assert_eq!(
        run_shift(Psllh, h, 4),
        h8([0x1010, 0x2020, 0x3030, 0x4040, 0x5050, 0x6060, 0x7070, 0x8080])
    );
    // amount masked with & 15: 20 behaves like 4, 16 like 0
    assert_eq!(run_shift(Psllh, h, 20), run_shift(Psllh, h, 4));
    assert_eq!(run_shift(Psllh, h, 16), h);
    assert_eq!(
        run_shift(Psrlh, h, 4),
        h8([0x210, 0x220, 0x230, 0x240, 0x250, 0x260, 0x270, 0x280])
    );
    let s = h8([0x8000, 0x7FFF, 0xFFFF, 0x0010, 0x8001, 0x4000, 0xF000, 0]);
    assert_eq!(
        run_shift(Psrah, s, 4),
        h8([0xF800, 0x07FF, 0xFFFF, 0x0001, 0xF800, 0x0400, 0xFF00, 0])
    );
    assert_eq!(run_shift(Psrah, s, 4 + 16), run_shift(Psrah, s, 4));
    assert_eq!(
        run_shift(Psrah, s, 31),
        h8([0xFFFF, 0, 0xFFFF, 0, 0xFFFF, 0, 0xFFFF, 0])
    );
    let w = w4(RS_W);
    assert_eq!(
        run_shift(Psllw, w, 4),
        w4([0x1111_1110, 0x2222_2220, 0x3333_3330, 0x4444_4440])
    );
    assert_eq!(
        run_shift(Psllw, w4([0x1111_1111; 4]), 31),
        w4([0x8000_0000; 4])
    );
    assert_eq!(
        run_shift(Psrlw, w4([0x8000_0000, 0xFFFF_FFFF, 0x2222_2222, 1]), 4),
        w4([0x0800_0000, 0x0FFF_FFFF, 0x0222_2222, 0])
    );
    assert_eq!(
        run_shift(Psraw, w4([0x8000_0000, 0x7FFF_FFFF, 0xF000_0000, 0x10]), 4),
        w4([0xF800_0000, 0x07FF_FFFF, 0xFF00_0000, 1])
    );
    assert_eq!(
        run_shift(Psraw, w4([0x8000_0000; 4]), 31),
        w4([0xFFFF_FFFF; 4])
    );
}

// ------------------------------------------------------- HI/LO helpers

#[derive(Debug, PartialEq, Eq)]
struct Out {
    rd: u128,
    lo: u128,
    hi: u128,
}

fn hl_state(c: &Cpu) -> (u128, u128) {
    (pair(reg(c, LO), reg(c, LO1)), pair(reg(c, HI), reg(c, HI1)))
}

fn set_hl(c: &mut Cpu, lo: u128, hi: u128) {
    c.st.regs[LO.0 as usize] = lo64(lo);
    c.st.regs[LO1.0 as usize] = hi64(lo);
    c.st.regs[HI.0 as usize] = lo64(hi);
    c.st.regs[HI1.0 as usize] = hi64(hi);
}

fn run_hilo(op: Philo, rs: u128, rt: u128, lo: u128, hi: u128) -> Out {
    let mut c = Cpu::new(&[Op::Philo {
        op,
        rd: V0,
        rs: A0,
        rt: A1,
    }]);
    set128(&mut c, A0, rs);
    set128(&mut c, A1, rt);
    set_hl(&mut c, lo, hi);
    c.ok();
    assert_eq!(get128(&c, A0), rs);
    assert_eq!(get128(&c, A1), rt);
    let (lo, hi) = hl_state(&c);
    Out {
        rd: get128(&c, V0),
        lo,
        hi,
    }
}

#[test]
fn pmultw_pmultuw() {
    // pipe 0: -3 * 5 = -15; pipe 1: 0x40000000 * 6 = 0x1_8000_0000
    let rs = w4([0xFFFF_FFFD, 9, 0x4000_0000, 9]);
    let rt = w4([5, 7, 6, 7]);
    let o = run_hilo(Philo::Pmultw, rs, rt, 0, 0);
    assert_eq!(o.rd, pair(0xFFFF_FFFF_FFFF_FFF1, 0x1_8000_0000));
    assert_eq!(o.lo, pair(0xFFFF_FFFF_FFFF_FFF1, sx(0x8000_0000)));
    assert_eq!(o.hi, pair(u64::MAX, 1));
    // unsigned: 0xFFFFFFFF^2 = 0xFFFFFFFE_00000001; 0x80000000 * 2 = 2^32
    let rs = w4([0xFFFF_FFFF, 9, 0x8000_0000, 9]);
    let rt = w4([0xFFFF_FFFF, 7, 2, 7]);
    let o = run_hilo(Philo::Pmultuw, rs, rt, 0, 0);
    assert_eq!(o.rd, pair(0xFFFF_FFFE_0000_0001, 0x1_0000_0000));
    assert_eq!(o.lo, pair(1, 0));
    assert_eq!(o.hi, pair(0xFFFF_FFFF_FFFF_FFFE, 1));
}

#[test]
fn pmaddw_pmsubw_pmadduw() {
    // pmaddw: acc0 = 0xFFFFFFFF (LO sign-extended form), + 1*1 carries into HI.
    let rs = w4([1, 0, 2, 0]);
    let rt = w4([1, 0, 3, 0]);
    let o = run_hilo(Philo::Pmaddw, rs, rt, pair(u64::MAX, 0), 0);
    assert_eq!(o.rd, pair(0x1_0000_0000, 6));
    assert_eq!(o.lo, pair(0, 6));
    assert_eq!(o.hi, pair(1, 0));
    // pmsubw: acc0 = 0x1_0000_0000 (HI=1, LO=0) - 1 -> 0xFFFFFFFF; pipe 1: 10 - 6.
    let o = run_hilo(Philo::Pmsubw, rs, rt, pair(0, 10), pair(1, 0));
    assert_eq!(o.rd, pair(0xFFFF_FFFF, 4));
    assert_eq!(o.lo, pair(u64::MAX, 4));
    assert_eq!(o.hi, pair(0, 0));
    // pmadduw: 0xFFFFFFFF + 0xFFFFFFFF^2 = 0xFFFFFFFF_00000000
    let rs = w4([0xFFFF_FFFF, 0, 3, 0]);
    let rt = w4([0xFFFF_FFFF, 0, 4, 0]);
    let o = run_hilo(Philo::Pmadduw, rs, rt, pair(u64::MAX, 0), 0);
    assert_eq!(o.rd, pair(0xFFFF_FFFF_0000_0000, 12));
    assert_eq!(o.lo, pair(0, 12));
    assert_eq!(o.hi, pair(u64::MAX, 0));
}

#[test]
fn pdivw_pdivuw() {
    let nodest = |o: &Out| assert_eq!(o.rd, 0, "div writes no rd");
    // signed: -7/2 = -3 r -1 ; 100/7 = 14 r 2
    let o = run_hilo(
        Philo::Pdivw,
        w4([0xFFFF_FFF9, 1, 100, 1]),
        w4([2, 1, 7, 1]),
        0,
        0,
    );
    nodest(&o);
    assert_eq!(o.lo, pair(sx(0xFFFF_FFFD), 14));
    assert_eq!(o.hi, pair(u64::MAX, 2));
    // divide by zero: negative dividend -> q = 1; positive -> q = -1; rem = dividend
    let o = run_hilo(
        Philo::Pdivw,
        w4([0xFFFF_FFFB, 1, 5, 1]),
        w4([0, 1, 0, 1]),
        0,
        0,
    );
    assert_eq!(o.lo, pair(1, u64::MAX));
    assert_eq!(o.hi, pair(sx(0xFFFF_FFFB), 5));
    // MIN / -1: q = MIN, r = 0 (no trap)
    let o = run_hilo(
        Philo::Pdivw,
        w4([0x8000_0000, 1, 0x8000_0000, 1]),
        w4([0xFFFF_FFFF, 1, 1, 1]),
        0,
        0,
    );
    assert_eq!(o.lo, pair(sx(0x8000_0000), sx(0x8000_0000)));
    assert_eq!(o.hi, pair(0, 0));
    // unsigned
    let o = run_hilo(
        Philo::Pdivuw,
        w4([0xFFFF_FFFF, 1, 0x8000_0001, 1]),
        w4([0x10, 1, 0, 1]),
        0,
        0,
    );
    nodest(&o);
    assert_eq!(o.lo, pair(0x0FFF_FFFF, u64::MAX));
    assert_eq!(o.hi, pair(0xF, sx(0x8000_0001)));
}

#[test]
fn pdivbw() {
    let run = |rs: [u32; 4], d: u16| {
        // rt halfword 0 is the divisor; the rest of rt must be ignored.
        let rt = h8([d, 0x1234, 0x5678, 0x9ABC, 0xDEF0, 1, 2, 3]);
        let o = run_hilo(Philo::Pdivbw, w4(rs), rt, 0, 0);
        assert_eq!(o.rd, 0, "pdivbw writes no rd");
        (o.lo, o.hi)
    };
    let lanes = |lo: [u32; 4], hi: [u32; 4]| (w4(lo), w4(hi));
    assert_eq!(
        run([100, 0xFFFF_FF9C, 6, 0xFFFF_FFFF], 7),
        lanes([14, 0xFFFF_FFF2, 0, 0], [2, 0xFFFF_FFFE, 6, 0xFFFF_FFFF])
    );
    // divisor is sign-extended: -3
    assert_eq!(
        run([10, 0xFFFF_FFF6, 0, 1], 0xFFFD),
        lanes([0xFFFF_FFFD, 3, 0, 0], [1, 0xFFFF_FFFF, 0, 1])
    );
    // by zero: q = 1 if dividend < 0 else -1; r = dividend
    assert_eq!(
        run([5, 0xFFFF_FFFB, 0, 0x8000_0000], 0),
        lanes(
            [0xFFFF_FFFF, 1, 0xFFFF_FFFF, 1],
            [5, 0xFFFF_FFFB, 0, 0x8000_0000]
        )
    );
}

const MH_RS: [u16; 8] = [1, 2, 3, 4, 5, 6, 7, 0xFFF8];
const MH_RT: [u16; 8] = [10, 20, 30, 40, 50, 60, 70, 100];

/// LO / HI as four words each: [w0, w1, w2, w3].
fn lh(lo: [u32; 4], hi: [u32; 4]) -> (u128, u128) {
    (w4(lo), w4(hi))
}

#[test]
fn pmulth_pmaddh_pmsubh_layout() {
    // products p0..p7 = 10, 40, 90, 160, 250, 360, 490, -800
    let (rs, rt) = (h8(MH_RS), h8(MH_RT));
    let (elo, ehi) = lh([10, 40, 250, 360], [90, 160, 490, 0xFFFF_FCE0]);
    let o = run_hilo(Philo::Pmulth, rs, rt, w4([9; 4]), w4([9; 4]));
    assert_eq!((o.lo, o.hi), (elo, ehi));
    assert_eq!(o.rd, w4([10, 90, 250, 490]));
    // accumulate onto LO = 1,2,5,6 (w0,w1,w2,w3), HI = 3,4,7,8
    let (alo, ahi) = (w4([1, 2, 5, 6]), w4([3, 4, 7, 8]));
    let (elo, ehi) = lh([11, 42, 255, 366], [93, 164, 497, 0xFFFF_FCE8]);
    let o = run_hilo(Philo::Pmaddh, rs, rt, alo, ahi);
    assert_eq!((o.lo, o.hi), (elo, ehi));
    assert_eq!(o.rd, w4([11, 93, 255, 497]));
    let (elo, ehi) = lh(
        [0xFFFF_FFF7, 0xFFFF_FFDA, 0xFFFF_FF0B, 0xFFFF_FE9E],
        [0xFFFF_FFA9, 0xFFFF_FF64, 0xFFFF_FE1D, 808],
    );
    let o = run_hilo(Philo::Pmsubh, rs, rt, alo, ahi);
    assert_eq!((o.lo, o.hi), (elo, ehi));
    assert_eq!(
        o.rd,
        w4([0xFFFF_FFF7, 0xFFFF_FFA9, 0xFFFF_FF0B, 0xFFFF_FE1D])
    );
}

#[test]
fn phmadh_phmsbh() {
    // Same products. Pair m = (p(2m), p(2m+1)); even word = p(2m+1) +/- p(2m),
    // odd word = p(2m+1) (resp. its bitwise not), at the layout positions.
    let (rs, rt) = (h8(MH_RS), h8(MH_RT));
    let (elo, ehi) = lh([50, 40, 610, 360], [250, 160, 0xFFFF_FECA, 0xFFFF_FCE0]);
    let o = run_hilo(Philo::Phmadh, rs, rt, 0, 0);
    assert_eq!((o.lo, o.hi), (elo, ehi));
    assert_eq!(o.rd, w4([50, 250, 610, 0xFFFF_FECA]));
    let (elo, ehi) = lh(
        [30, 0xFFFF_FFD7, 110, 0xFFFF_FE97],
        [70, 0xFFFF_FF5F, 0xFFFF_FAF6, 0x31F],
    );
    let o = run_hilo(Philo::Phmsbh, rs, rt, 0, 0);
    assert_eq!((o.lo, o.hi), (elo, ehi));
    assert_eq!(o.rd, w4([30, 70, 110, 0xFFFF_FAF6]));
}

#[test]
fn pmfhi_pmflo_pmthi_pmtlo() {
    let v = 0x0011_2233_4455_6677_8899_AABB_CCDD_EEFF_u128;
    let u = 0xF0E0_D0C0_B0A0_9080_7060_5040_3020_1000_u128;
    let o = run_hilo(Philo::Pmfhi, 0, 0, u, v);
    assert_eq!((o.rd, o.hi, o.lo), (v, v, u));
    let o = run_hilo(Philo::Pmflo, 0, 0, u, v);
    assert_eq!((o.rd, o.hi, o.lo), (u, v, u));
    // pmthi: HI = rs.lo, HI1 = rs.hi; LO untouched.
    let o = run_hilo(Philo::Pmthi, pair(0x1111, 0x2222), 0, u, v);
    assert_eq!((o.hi, o.lo), (pair(0x1111, 0x2222), u));
    let o = run_hilo(Philo::Pmtlo, pair(0x3333, 0x4444), 0, u, v);
    assert_eq!((o.lo, o.hi), (pair(0x3333, 0x4444), v));
}

fn run_pmfhl(fmt: u8, lo: u128, hi: u128) -> u128 {
    let mut c = Cpu::new(&[Op::Pmfhl { rd: V0, fmt }]);
    set_hl(&mut c, lo, hi);
    c.ok();
    get128(&c, V0)
}

#[test]
fn pmfhl_slw_saturation() {
    // (HI.w0, LO.w0) as i64 saturated to i32, sign-extended; w1 words ignored.
    let t = |hi0: u32, lo0: u32, want: u64| {
        let lo = (0xAAAA_AAAAu64 << 32 | lo0 as u64) as u128;
        let hi = (0xBBBB_BBBBu64 << 32 | hi0 as u64) as u128;
        assert_eq!(
            lo64(run_pmfhl(2, lo, hi)),
            want,
            "hi0={hi0:#x} lo0={lo0:#x}"
        );
    };
    t(0, 0x7FFF_FFFF, 0x7FFF_FFFF); // in range
    t(0, 0x8000_0000, 0x7FFF_FFFF); // just above max
    t(1, 0, 0x7FFF_FFFF);
    t(0xFFFF_FFFF, 0x8000_0000, 0xFFFF_FFFF_8000_0000); // exactly MIN
    t(0xFFFF_FFFF, 0x7FFF_FFFF, 0xFFFF_FFFF_8000_0000); // below MIN
    t(0x8000_0000, 0, 0xFFFF_FFFF_8000_0000);
    t(0xFFFF_FFFF, 0xFFFF_FFF0, 0xFFFF_FFFF_FFFF_FFF0); // -16
    t(0, 0x1234, 0x1234);
}

#[test]
fn pmfhl_sh() {
    // pipe 0: LO.w0 = 0x7FFF, LO.w1 = 65536, HI.w0 = -32768, HI.w1 = -2
    // pipe 1: LO.w2 = 5, LO.w3 = 0x80000000, HI.w2 = 32767, HI.w3 = 32768
    let lo = pair(0x0001_0000_0000_7FFF, 0x8000_0000_0000_0005);
    let hi = pair(0xFFFF_FFFE_FFFF_8000, 0x0000_8000_0000_7FFF);
    let got = run_pmfhl(4, lo, hi);
    assert_eq!(lo64(got), 0xFFFE_8000_7FFF_7FFF);
    assert_eq!(hi64(got), 0x7FFF_7FFF_8000_0005);
}

// --------------------------------------------------------- pipeline 1

fn run_mul1(op: Mul, a: u64, b: u64, hi1: u64, lo1: u64) -> Cpu {
    let mut c = Cpu::new(&[Op::Mul {
        op,
        rd: V0,
        rs: A0,
        rt: A1,
    }]);
    c.set(A0, a).set(A1, b);
    c.st.regs[HI.0 as usize] = 0x1111;
    c.st.regs[LO.0 as usize] = 0x2222;
    c.st.regs[HI1.0 as usize] = hi1;
    c.st.regs[LO1.0 as usize] = lo1;
    c.ok();
    assert_eq!(
        (reg(&c, HI), reg(&c, LO)),
        (0x1111, 0x2222),
        "{op:?} touched HI/LO"
    );
    c
}

#[test]
fn mult1_family() {
    let c = run_mul1(Mul::Mult1, sx(0xFFFF_FFFD), 5, 0, 0);
    assert_eq!((reg(&c, HI1), reg(&c, LO1)), (u64::MAX, sx(0xFFFF_FFF1)));
    assert_eq!(c.r(V0), sx(0xFFFF_FFF1));
    let c = run_mul1(Mul::Multu1, 0xFFFF_FFFF, 0xFFFF_FFFF, 0, 0);
    assert_eq!((reg(&c, HI1), reg(&c, LO1)), (sx(0xFFFF_FFFE), 1));
    assert_eq!(c.r(V0), 1);
    // madd1: acc = 0xFFFFFFFF, + 1*1 = 2^32 -> LO1 = 0, HI1 = 1
    let c = run_mul1(Mul::Madd1, 1, 1, 0, u64::MAX);
    assert_eq!((reg(&c, HI1), reg(&c, LO1)), (1, 0));
    assert_eq!(c.r(V0), 0);
    // maddu1: 0xFFFFFFFF + 0xFFFFFFFF * 2 = 0x2_FFFF_FFFD
    let c = run_mul1(Mul::Maddu1, 0xFFFF_FFFF, 2, 0, u64::MAX);
    assert_eq!((reg(&c, HI1), reg(&c, LO1)), (2, sx(0xFFFF_FFFD)));
    assert_eq!(c.r(V0), sx(0xFFFF_FFFD));
}

#[test]
fn div1_family() {
    let run = |op: Div, a: u64, b: u64| {
        let mut c = Cpu::new(&[Op::Div { op, rs: A0, rt: A1 }]);
        c.set(A0, a).set(A1, b);
        c.st.regs[HI.0 as usize] = 0x1111;
        c.st.regs[LO.0 as usize] = 0x2222;
        c.ok();
        assert_eq!((reg(&c, HI), reg(&c, LO)), (0x1111, 0x2222));
        assert_eq!(c.r(V0), 0);
        (reg(&c, HI1), reg(&c, LO1))
    };
    assert_eq!(
        run(Div::Div1, sx(0xFFFF_FFF9), 2),
        (u64::MAX, sx(0xFFFF_FFFD))
    );
    assert_eq!(run(Div::Div1, 100, 7), (2, 14));
    assert_eq!(run(Div::Divu1, 0xFFFF_FFFF, 0x10), (0xF, 0x0FFF_FFFF));
    assert_eq!(run(Div::Div1, sx(0xFFFF_FFFB), 0), (sx(0xFFFF_FFFB), 1));
    assert_eq!(run(Div::Divu1, 7, 0), (7, u64::MAX));
}

// ------------------------------------------------------------------ SA

fn sa_after(op: Op, regs: &[(u8, u64)]) -> u64 {
    let mut c = Cpu::new(&[op]);
    c.st.regs[SA.0 as usize] = 0xFF; // sentinel
    for &(r, v) in regs {
        c.set(r, v);
    }
    c.ok();
    reg(&c, SA)
}

#[test]
fn sa_register_setters_and_mfsa() {
    // mtsab: (rs ^ imm) & 15 ; 0xF3 ^ 0x5 = 0xF6 -> 6
    assert_eq!(sa_after(Op::Mtsab { rs: A0, imm: 5 }, &[(A0, 0xF3)]), 6);
    // bits beyond bit 3 of imm / rs are masked out
    assert_eq!(
        sa_after(
            Op::Mtsab {
                rs: A0,
                imm: 0x8005
            },
            &[(A0, 0xABC0_0000)]
        ),
        5
    );
    // mtsah: ((rs ^ imm) & 7) * 2 ; 0x13 ^ 4 = 0x17 -> 7 * 2 = 14
    assert_eq!(sa_after(Op::Mtsah { rs: A0, imm: 4 }, &[(A0, 0x13)]), 14);
    assert_eq!(sa_after(Op::Mtsah { rs: A0, imm: 0 }, &[(A0, 0x18)]), 0);
    // mtsa: rs & 15
    assert_eq!(sa_after(Op::Mtsa { rs: A0 }, &[(A0, 0x1F3)]), 3);
    assert_eq!(sa_after(Op::Mtsa { rs: A0 }, &[(A0, 0x10)]), 0);
    // mtsa -> mfsa round trip
    let mut c = Cpu::new(&[Op::Mtsa { rs: A0 }, Op::Mfsa { rd: V0 }]);
    c.set(A0, 0x2B);
    c.ok();
    c.ok();
    assert_eq!(c.r(V0), 0xB);
    // mfsa rd = r0 writes nothing
    let mut c = Cpu::new(&[Op::Mfsa { rd: 0 }]);
    c.st.regs[SA.0 as usize] = 9;
    c.ok();
    assert_eq!(c.r(0), 0);
}

#[test]
fn qfsrv_byte_shifts() {
    let (rs, rt) = (b16(RS_B), b16(RT_B));
    let run = |sa: u64| {
        let mut c = Cpu::new(&[Op::Qfsrv {
            rd: V0,
            rs: A0,
            rt: A1,
        }]);
        set128(&mut c, A0, rs);
        set128(&mut c, A1, rt);
        c.st.regs[SA.0 as usize] = sa;
        c.ok();
        get128(&c, V0)
    };
    assert_eq!(run(0), rt);
    assert_eq!(
        run(1),
        b16([
            0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x2B, 0x2C, 0x2D, 0x2E,
            0x2F, 0x10
        ])
    );
    assert_eq!(
        run(8),
        b16([
            0x28, 0x29, 0x2A, 0x2B, 0x2C, 0x2D, 0x2E, 0x2F, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15,
            0x16, 0x17
        ])
    );
    assert_eq!(
        run(15),
        b16([
            0x2F, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C,
            0x1D, 0x1E
        ])
    );
}

#[test]
fn mtsab_then_qfsrv_end_to_end() {
    // mtsab a0, 3 with a0 = 8 -> (8 ^ 3) & 15 = 11; qfsrv shifts by 11 bytes.
    let mut c = Cpu::new(&[
        Op::Mtsab { rs: A0, imm: 3 },
        Op::Qfsrv {
            rd: V0,
            rs: T0,
            rt: T1,
        },
    ]);
    c.set(A0, 8);
    set128(&mut c, T0, b16(RS_B));
    set128(&mut c, T1, b16(RT_B));
    c.ok();
    c.ok();
    assert_eq!(
        get128(&c, V0),
        b16([
            0x2B, 0x2C, 0x2D, 0x2E, 0x2F, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18,
            0x19, 0x1A
        ])
    );
}

// ------------------------------------------------------------ r0 rules

#[test]
fn r0_destination_and_sources() {
    // rd = r0 writes nothing (neither half).
    let mut c = Cpu::new(&[Op::Pperm {
        op: Pperm::Pcpyld,
        rd: 0,
        rs: A0,
        rt: A1,
    }]);
    set128(&mut c, A0, w4(RS_W));
    set128(&mut c, A1, w4(RT_W));
    c.ok();
    assert_eq!((c.r(0), hi_of(&c, 0)), (0, 0));
    let mut c = Cpu::new(&[Op::Philo {
        op: Philo::Pmfhi,
        rd: 0,
        rs: 0,
        rt: 0,
    }]);
    c.st.regs[HI.0 as usize] = 5;
    c.st.regs[HI1.0 as usize] = 6;
    c.ok();
    assert_eq!((c.r(0), hi_of(&c, 0)), (0, 0));
    // r0 sources read 0 in both halves even if storage holds garbage.
    let mut c = Cpu::new(&[Op::Pperm {
        op: Pperm::Pextlw,
        rd: V0,
        rs: 0,
        rt: A1,
    }]);
    c.st.regs[0] = 0x1234;
    set_hi(&mut c, 0, 0x5678);
    set128(&mut c, A1, w4(RT_W));
    c.ok();
    assert_eq!(get128(&c, V0), w4([0x5555_5555, 0, 0x6666_6666, 0]));
    let mut c = Cpu::new(&[Op::Pperm {
        op: Pperm::Pcpyud,
        rd: V0,
        rs: 0,
        rt: A1,
    }]);
    c.st.regs[0] = 0x1234;
    set_hi(&mut c, 0, 0x5678);
    set128(&mut c, A1, w4(RT_W));
    c.ok();
    assert_eq!(get128(&c, V0), pair(0, hi64(w4(RT_W))));
    let mut c = Cpu::new(&[Op::Philo {
        op: Philo::Pmthi,
        rd: 0,
        rs: 0,
        rt: 0,
    }]);
    c.st.regs[0] = 0x1234;
    set_hi(&mut c, 0, 0x5678);
    c.st.regs[HI.0 as usize] = 9;
    c.ok();
    assert_eq!((reg(&c, HI), reg(&c, HI1)), (0, 0));
    // qfsrv with rt = r0, SA = 8: (rs:0) >> 64 = rs.lo in the high half.
    let mut c = Cpu::new(&[Op::Qfsrv {
        rd: V0,
        rs: A0,
        rt: 0,
    }]);
    c.st.regs[0] = 0x1234;
    set_hi(&mut c, 0, 0x5678);
    set128(&mut c, A0, w4(RS_W));
    c.st.regs[SA.0 as usize] = 8;
    c.ok();
    assert_eq!(get128(&c, V0), pair(0, lo64(w4(RS_W))));
}

// ------------------------------------------------------------ property

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn half(&mut self) -> u64 {
        const EDGE: [u64; 8] = [
            0,
            1,
            0x7FFF,
            0x8000,
            0xFFFF,
            0x8000_0000,
            0xFFFF_FFFF,
            u64::MAX,
        ];
        if self.next().is_multiple_of(4) {
            EDGE[(self.next() % 8) as usize]
        } else {
            self.next()
        }
    }
    fn v128(&mut self) -> u128 {
        let (a, b) = (self.half(), self.half());
        pair(a, b)
    }
}

/// Independent array model of the permutes (and abs / padsbh / varshifts).
fn model_perm(op: Pperm, rs: u128, rt: u128) -> u128 {
    use Pperm::*;
    let (sb, tb) = (to_b16(rs), to_b16(rt));
    let (sh, th) = (to_h8(rs), to_h8(rt));
    let (sw, tw) = (to_w4(rs), to_w4(rt));
    match op {
        Pextlb | Pextub => {
            let base = if op == Pextlb { 0 } else { 8 };
            let mut o = [0u8; 16];
            for i in 0..8 {
                o[2 * i] = tb[base + i];
                o[2 * i + 1] = sb[base + i];
            }
            b16(o)
        }
        Ppacb => {
            let mut o = [0u8; 16];
            for i in 0..8 {
                o[i] = tb[2 * i];
                o[8 + i] = sb[2 * i];
            }
            b16(o)
        }
        Pextlh | Pextuh => {
            let base = if op == Pextlh { 0 } else { 4 };
            let mut o = [0u16; 8];
            for i in 0..4 {
                o[2 * i] = th[base + i];
                o[2 * i + 1] = sh[base + i];
            }
            h8(o)
        }
        Ppach => {
            let mut o = [0u16; 8];
            for i in 0..4 {
                o[i] = th[2 * i];
                o[4 + i] = sh[2 * i];
            }
            h8(o)
        }
        Pinth => {
            let mut o = [0u16; 8];
            for i in 0..4 {
                o[2 * i] = th[i];
                o[2 * i + 1] = sh[4 + i];
            }
            h8(o)
        }
        Pinteh => {
            let mut o = [0u16; 8];
            for i in 0..4 {
                o[2 * i] = th[2 * i];
                o[2 * i + 1] = sh[2 * i];
            }
            h8(o)
        }
        Pcpyh => h8(std::array::from_fn(|i| th[i / 4 * 4])),
        Pexch => h8(std::array::from_fn(|i| th[i / 4 * 4 + [0, 2, 1, 3][i % 4]])),
        Pexeh => h8(std::array::from_fn(|i| th[i / 4 * 4 + [2, 1, 0, 3][i % 4]])),
        Prevh => h8(std::array::from_fn(|i| th[i / 4 * 4 + 3 - i % 4])),
        Pextlw => w4([tw[0], sw[0], tw[1], sw[1]]),
        Pextuw => w4([tw[2], sw[2], tw[3], sw[3]]),
        Ppacw => w4([tw[0], tw[2], sw[0], sw[2]]),
        Pcpyld => w4([tw[0], tw[1], sw[0], sw[1]]),
        Pcpyud => w4([sw[2], sw[3], tw[2], tw[3]]),
        Pexcw => w4([tw[0], tw[2], tw[1], tw[3]]),
        Pexew => w4([tw[2], tw[1], tw[0], tw[3]]),
        Prot3w => w4([tw[1], tw[2], tw[0], tw[3]]),
        Pext5 => w4(tw.map(|w| {
            ((w >> 15) & 1) << 31 | ((w >> 10) & 31) << 19 | ((w >> 5) & 31) << 11 | (w & 31) << 3
        })),
        Ppac5 => w4(tw.map(|w| {
            ((w >> 31) & 1) << 15 | ((w >> 19) & 31) << 10 | ((w >> 11) & 31) << 5 | ((w >> 3) & 31)
        })),
        Pabsw => w4(tw.map(|w| {
            let v = w as i32 as i64;
            v.abs().min(0x7FFF_FFFF) as u32
        })),
        Pabsh => h8(th.map(|h| {
            let v = h as i16 as i32;
            v.abs().min(0x7FFF) as u16
        })),
        Padsbh => h8(std::array::from_fn(|i| {
            if i < 4 {
                sh[i].wrapping_sub(th[i])
            } else {
                sh[i].wrapping_add(th[i])
            }
        })),
        Psllvw | Psrlvw | Psravw => {
            let one = |s: u32, t: u32| -> u64 {
                let n = s & 31;
                let r = match op {
                    Psllvw => t << n,
                    Psrlvw => t >> n,
                    _ => ((t as i32) >> n) as u32,
                };
                sx(r)
            };
            pair(one(sw[0], tw[0]), one(sw[2], tw[2]))
        }
    }
}

#[test]
fn property_permutes_match_model() {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    for op in pc_port_arch_mips::mmi2::ALL_PERM {
        for _ in 0..300 {
            let (a, b) = (r.v128(), r.v128());
            assert_eq!(
                run_perm(op, a, b),
                model_perm(op, a, b),
                "{op:?} a={a:#034x} b={b:#034x}"
            );
        }
    }
}

fn products(rs: u128, rt: u128) -> [i32; 8] {
    let (a, b) = (to_h8(rs), to_h8(rt));
    std::array::from_fn(|k| (a[k] as i16 as i32).wrapping_mul(b[k] as i16 as i32))
}

/// Layout slot of product k: (is_hi, word index 0..4).
fn slot(k: usize) -> (bool, usize) {
    (k % 4 >= 2, k / 4 * 2 + k % 2)
}

#[test]
fn property_pmulth_phmadh_phmsbh_match_model() {
    let mut r = Rng(0xD1B5_4A32_D192_ED03);
    for _ in 0..300 {
        let (a, b) = (r.v128(), r.v128());
        let p = products(a, b);
        let (mut lo, mut hi) = ([0u32; 4], [0u32; 4]);
        for (k, &pk) in p.iter().enumerate() {
            let (h, w) = slot(k);
            if h {
                hi[w] = pk as u32
            } else {
                lo[w] = pk as u32
            }
        }
        let o = run_hilo(Philo::Pmulth, a, b, 0, 0);
        assert_eq!((o.lo, o.hi), (w4(lo), w4(hi)), "pmulth {a:#x} {b:#x}");
        assert_eq!(o.rd, w4([lo[0], hi[0], lo[2], hi[2]]));
        for (op, sub) in [(Philo::Phmadh, false), (Philo::Phmsbh, true)] {
            let (mut lo, mut hi) = ([0u32; 4], [0u32; 4]);
            for m in 0..4 {
                let (e, od) = (p[2 * m], p[2 * m + 1]);
                let even = if sub {
                    od.wrapping_sub(e)
                } else {
                    od.wrapping_add(e)
                } as u32;
                let odd = if sub { !(od as u32) } else { od as u32 };
                for (k, v) in [(2 * m, even), (2 * m + 1, odd)] {
                    let (h, w) = slot(k);
                    if h {
                        hi[w] = v
                    } else {
                        lo[w] = v
                    }
                }
            }
            let o = run_hilo(op, a, b, 0, 0);
            assert_eq!((o.lo, o.hi), (w4(lo), w4(hi)), "{op:?} {a:#x} {b:#x}");
            assert_eq!(o.rd, w4([lo[0], hi[0], lo[2], hi[2]]));
        }
    }
}

#[test]
fn property_pmultw_matches_i128_model() {
    let mut r = Rng(0x2545_F491_4F6C_DD1D);
    for _ in 0..300 {
        let (a, b) = (r.v128(), r.v128());
        let (sw, tw) = (to_w4(a), to_w4(b));
        for (op, signed) in [(Philo::Pmultw, true), (Philo::Pmultuw, false)] {
            let o = run_hilo(op, a, b, 0, 0);
            let mut want = (0u128, 0u128, 0u128);
            for pipe in 0..2 {
                let (x, y) = (sw[2 * pipe], tw[2 * pipe]);
                let prod: i128 = if signed {
                    x as i32 as i128 * y as i32 as i128
                } else {
                    x as i128 * y as i128
                };
                let p = prod as u64;
                let sh = 64 * pipe;
                want.0 |= (p as u128) << sh;
                want.1 |= (sx(p as u32) as u128) << sh;
                want.2 |= (sx((p >> 32) as u32) as u128) << sh;
            }
            assert_eq!((o.rd, o.lo, o.hi), want, "{op:?} {a:#x} {b:#x}");
        }
    }
}
