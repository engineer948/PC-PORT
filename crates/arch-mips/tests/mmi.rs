// SPDX-License-Identifier: GPL-3.0-or-later
//! MMI part 1 (D65): raw-word decode table (hand-assembled, not built with
//! `isa::encode` / `mmi::encoding`), known-value semantics through the
//! interpreter, and a property test against an independent i128 model.

mod common;

use common::*;
use pc_port_arch_mips::gpr_hi;
use pc_port_arch_mips::isa::*;
use pc_port_arch_mips::mmi::{self, Pmmi};
use pc_port_core::Arch;

fn mm(op: Pmmi, rd: u8, rs: u8, rt: u8) -> Op {
    Op::Mmi { op, rd, rs, rt }
}

fn hi_of(c: &Cpu, r: u8) -> u64 {
    c.st.regs[gpr_hi(r).0 as usize]
}

fn set_hi(c: &mut Cpu, r: u8, v: u64) {
    c.st.regs[gpr_hi(r).0 as usize] = v;
}

// ------------------------------------------------------------ raw words

/// word = 0x70000000 | rs<<21 | rt<<16 | rd<<11 | sub<<6 | funct, assembled
/// by hand with rd = v0 (2), rs = a0 (4), rt = a1 (5): base 0x70851000.
/// MMI0 = funct 0x08, MMI1 = 0x28, MMI2 = 0x09, MMI3 = 0x29.
const RAW: &[(u32, Pmmi, &str)] = &[
    // MMI0
    (0x7085_1008, Pmmi::Paddw, "paddw v0, a0, a1"),
    (0x7085_1048, Pmmi::Psubw, "psubw v0, a0, a1"),
    (0x7085_1088, Pmmi::Pcgtw, "pcgtw v0, a0, a1"),
    (0x7085_10C8, Pmmi::Pmaxw, "pmaxw v0, a0, a1"),
    (0x7085_1108, Pmmi::Paddh, "paddh v0, a0, a1"),
    (0x7085_1148, Pmmi::Psubh, "psubh v0, a0, a1"),
    (0x7085_1188, Pmmi::Pcgth, "pcgth v0, a0, a1"),
    (0x7085_11C8, Pmmi::Pmaxh, "pmaxh v0, a0, a1"),
    (0x7085_1208, Pmmi::Paddb, "paddb v0, a0, a1"),
    (0x7085_1248, Pmmi::Psubb, "psubb v0, a0, a1"),
    (0x7085_1288, Pmmi::Pcgtb, "pcgtb v0, a0, a1"),
    (0x7085_1408, Pmmi::Paddsw, "paddsw v0, a0, a1"),
    (0x7085_1448, Pmmi::Psubsw, "psubsw v0, a0, a1"),
    (0x7085_1508, Pmmi::Paddsh, "paddsh v0, a0, a1"),
    (0x7085_1548, Pmmi::Psubsh, "psubsh v0, a0, a1"),
    (0x7085_1608, Pmmi::Paddsb, "paddsb v0, a0, a1"),
    (0x7085_1648, Pmmi::Psubsb, "psubsb v0, a0, a1"),
    // MMI1
    (0x7085_10A8, Pmmi::Pceqw, "pceqw v0, a0, a1"),
    (0x7085_10E8, Pmmi::Pminw, "pminw v0, a0, a1"),
    (0x7085_11A8, Pmmi::Pceqh, "pceqh v0, a0, a1"),
    (0x7085_11E8, Pmmi::Pminh, "pminh v0, a0, a1"),
    (0x7085_12A8, Pmmi::Pceqb, "pceqb v0, a0, a1"),
    (0x7085_1428, Pmmi::Padduw, "padduw v0, a0, a1"),
    (0x7085_1468, Pmmi::Psubuw, "psubuw v0, a0, a1"),
    (0x7085_1528, Pmmi::Padduh, "padduh v0, a0, a1"),
    (0x7085_1568, Pmmi::Psubuh, "psubuh v0, a0, a1"),
    (0x7085_1628, Pmmi::Paddub, "paddub v0, a0, a1"),
    (0x7085_1668, Pmmi::Psubub, "psubub v0, a0, a1"),
    // MMI2
    (0x7085_1489, Pmmi::Pand, "pand v0, a0, a1"),
    (0x7085_14C9, Pmmi::Pxor, "pxor v0, a0, a1"),
    // MMI3
    (0x7085_14A9, Pmmi::Por, "por v0, a0, a1"),
    (0x7085_14E9, Pmmi::Pnor, "pnor v0, a0, a1"),
];

#[test]
fn raw_words_decode_and_disassemble() {
    assert_eq!(RAW.len(), 32);
    for &(w, op, text) in RAW {
        let want = mm(op, 2, 4, 5);
        assert_eq!(decode(w), want, "{w:#010x}");
        assert_eq!(disasm(&decode(w), 0x1000), text, "{w:#010x}");
        // The decoded op re-encodes to the same word.
        assert_eq!(encode(&want), w, "{text}");
    }
    // All 32 raw words are distinct ops.
    let mut ops: Vec<_> = RAW.iter().map(|r| format!("{:?}", r.1)).collect();
    ops.sort();
    ops.dedup();
    assert_eq!(ops.len(), 32);
}

#[test]
fn raw_register_fields() {
    // paddw v1, at, v0: rs=1 rt=2 rd=3 → 0x70000000 | 1<<21 | 2<<16 | 3<<11 | 8
    assert_eq!(decode(0x7022_1808), mm(Pmmi::Paddw, 3, 1, 2));
    assert_eq!(disasm(&decode(0x7022_1808), 0), "paddw v1, at, v0");
    // pnor ra, fp, sp: rs=30<<21 = 0x03C00000, rt=29<<16 = 0x001D0000,
    // rd=31<<11 = 0xF800, sub 0x13<<6 | funct 0x29 = 0x4E9
    assert_eq!(decode(0x73DD_FCE9), mm(Pmmi::Pnor, 31, 30, 29));
    assert_eq!(disasm(&decode(0x73DD_FCE9), 0), "pnor ra, fp, sp");
}

#[test]
fn raw_plzcw() {
    // plzcw v1, a0 (a real game word)
    assert_eq!(decode(0x7080_1804), Op::Plzcw { rd: 3, rs: 4 });
    assert_eq!(disasm(&decode(0x7080_1804), 0), "plzcw v1, a0");
    assert_eq!(encode(&Op::Plzcw { rd: 3, rs: 4 }), 0x7080_1804);
}

#[test]
fn unused_mmi_slots_stay_reserved() {
    for w in [
        0x7085_12C8u32, // MMI0 sub-op 0x0B
        0x7085_146B,    // funct 0x2B is no MMI group
        0x4C00_0000,    // opcode 0x13
    ] {
        assert_eq!(decode(w), Op::Reserved(w), "{w:#010x}");
    }
}

// --------------------------------------------------------- known values

type V = (u64, u64);

fn run_mm(op: Pmmi, a: V, b: V) -> V {
    let mut c = Cpu::new(&[mm(op, V0, A0, A1)]);
    c.set(A0, a.0).set(A1, b.0);
    set_hi(&mut c, A0, a.1);
    set_hi(&mut c, A1, b.1);
    c.ok();
    assert_eq!((c.r(A0), hi_of(&c, A0)), a);
    assert_eq!((c.r(A1), hi_of(&c, A1)), b);
    (c.r(V0), hi_of(&c, V0))
}

/// The vector in both halves: both are computed, and the same way.
fn chk(op: Pmmi, a: u64, b: u64, want: u64) {
    assert_eq!(
        run_mm(op, (a, a), (b, b)),
        (want, want),
        "{op:?} {a:#x} {b:#x}"
    );
}

#[test]
fn wrapping_lanes_do_not_carry_or_borrow() {
    // PADDB lane0 0xFF + 0x01 wraps to 0, lane1 stays 0x00 (no carry)
    chk(Pmmi::Paddb, 0x00FF, 0x0001, 0x0000);
    // lane1 0x12 + 0x01 = 0x13, lane0 0xFF + 0x01 = 0x00
    chk(Pmmi::Paddb, 0x12FF, 0x0101, 0x1300);
    // PADDH: 0xFFFF + 1 = 0 in lane0; lane1 1 + 1 = 2
    chk(Pmmi::Paddh, 0x0001_FFFF, 0x0001_0001, 0x0002_0000);
    // PADDW
    chk(
        Pmmi::Paddw,
        0x0000_0001_FFFF_FFFF,
        0x0000_0001_0000_0001,
        0x0000_0002_0000_0000,
    );
    // PSUBW lane0 0 - 1 = 0xFFFFFFFF, lane1 5 - 2 = 3 (no borrow)
    chk(
        Pmmi::Psubw,
        0x0000_0005_0000_0000,
        0x0000_0002_0000_0001,
        0x0000_0003_FFFF_FFFF,
    );
    // PSUBH lane0 0 - 1 = 0xFFFF, lane1 1 - 0 = 1
    chk(Pmmi::Psubh, 0x0001_0000, 0x0000_0001, 0x0001_FFFF);
    // PSUBB lane0 0 - 1 = 0xFF, lane1 1 - 0 = 1
    chk(Pmmi::Psubb, 0x0100, 0x0001, 0x01FF);
    // PSUB is rs - rt, not rt - rs
    chk(Pmmi::Psubw, 5, 3, 2);
}

#[test]
fn halves_are_independent() {
    // Distinct halves: low and high computed separately.
    let r = run_mm(
        Pmmi::Paddw,
        (0x0000_0001_0000_0002, 0x0000_0010_0000_0020),
        (0x0000_0003_0000_0004, 0x0000_0030_0000_0040),
    );
    assert_eq!(r, (0x0000_0004_0000_0006, 0x0000_0040_0000_0060));
    // Saturation in the high half only.
    let r = run_mm(Pmmi::Padduw, (1, 0xFFFF_FFFF), (1, 1));
    assert_eq!(r, (2, 0xFFFF_FFFF));
}

#[test]
fn signed_saturation_edges() {
    // PADDSW lane0 (-2^31) + (-1) clamps to 0x80000000; lane1 0x7FFFFFFF + 1 to 0x7FFFFFFF
    chk(
        Pmmi::Paddsw,
        0x7FFF_FFFF_8000_0000,
        0x0000_0001_FFFF_FFFF,
        0x7FFF_FFFF_8000_0000,
    );
    chk(Pmmi::Paddsw, 5, 6, 11);
    // PSUBSW lane0 0x80000000 - 1 clamps low; lane1 0x7FFFFFFF - (-1) clamps high
    chk(
        Pmmi::Psubsw,
        0x7FFF_FFFF_8000_0000,
        0xFFFF_FFFF_0000_0001,
        0x7FFF_FFFF_8000_0000,
    );
    // PADDSH: lane0 1+1, lane1 0x7FFF+1 → 0x7FFF, lane2 0x8000-1 → 0x8000, lane3 0x7FFF+1
    chk(
        Pmmi::Paddsh,
        0x7FFF_8000_7FFF_0001,
        0x0001_FFFF_0001_0001,
        0x7FFF_8000_7FFF_0002,
    );
    // PSUBSH: lane0 5-3=2, lane1 0-1=-1, lane2 0x7FFF-(-1) → 0x7FFF, lane3 0x8000-1 → 0x8000
    chk(
        Pmmi::Psubsh,
        0x8000_7FFF_0000_0005,
        0x0001_FFFF_0001_0003,
        0x8000_7FFF_FFFF_0002,
    );
    // PADDSB per byte (lane0 first): 100+100→127, 0+16, -128+127=-1, 127-1=126,
    // -1-1=-2, 1+1, -128-1→-128, 127+1→127
    chk(
        Pmmi::Paddsb,
        0x7F80_01FF_7F80_0064,
        0x01FF_01FF_FF7F_1064,
        0x7F80_02FE_7EFF_107F,
    );
    // PSUBSB per byte: 100-100=0, 0-16=-16, -128-127→-128, 127+1→127, -1+1=0,
    // 1-1=0, -128+1=-127, 127-1=126
    chk(
        Pmmi::Psubsb,
        0x7F80_01FF_7F80_0064,
        0x01FF_01FF_FF7F_1064,
        0x7E81_0000_7F80_F000,
    );
}

#[test]
fn unsigned_saturation_edges() {
    // PADDUW lane0 0xFFFFFFFF+1 → 0xFFFFFFFF, lane1 5+6
    chk(
        Pmmi::Padduw,
        0x0000_0005_FFFF_FFFF,
        0x0000_0006_0000_0001,
        0x0000_000B_FFFF_FFFF,
    );
    // unsigned: 0x80000000 + 0x80000000 saturates to 0xFFFFFFFF (signed would wrap)
    chk(Pmmi::Padduw, 0x8000_0000, 0x8000_0000, 0xFFFF_FFFF);
    // PSUBUW lane0 0-1 → 0, lane1 7-3 = 4
    chk(
        Pmmi::Psubuw,
        0x0000_0007_0000_0000,
        0x0000_0003_0000_0001,
        0x0000_0004_0000_0000,
    );
    // unsigned: 0x80000000 - 1 = 0x7FFFFFFF
    chk(Pmmi::Psubuw, 0x8000_0000, 1, 0x7FFF_FFFF);
    // PADDUH: FFFF+1, 1+2, 8000+8000, FFFF+1 (lane0 first)
    chk(
        Pmmi::Padduh,
        0xFFFF_8000_0001_FFFF,
        0x0001_8000_0002_0001,
        0xFFFF_FFFF_0003_FFFF,
    );
    // PSUBUH: 1-2 → 0, 0x8000-0x7FFF = 1, 5-6 → 0, 0-1 → 0
    chk(
        Pmmi::Psubuh,
        0x0000_0005_8000_0001,
        0x0001_0006_7FFF_0002,
        0x0000_0000_0001_0000,
    );
    // PADDUB: 0xFF+1 → 0xFF, 0x80+0x80 → 0xFF, 0x10+0x20 = 0x30
    chk(
        Pmmi::Paddub,
        0x0000_0000_0010_80FF,
        0x0000_0000_0020_8001,
        0x0000_0000_0030_FFFF,
    );
    // PSUBUB: 0x10-0x20 → 0, 0-1 → 0, 0x30-0x10 = 0x20, 0x80-0x01 = 0x7F
    chk(
        Pmmi::Psubub,
        0x0000_0000_8030_0010,
        0x0000_0000_0110_0120,
        0x0000_0000_7F20_0000,
    );
}

#[test]
fn compares_and_max_min_are_signed() {
    // PCGTB: lane0 0x80 > 0x7F? no (-128 > 127); lane1 0x7F > 0x80? yes;
    // lane2 equal → 0
    chk(Pmmi::Pcgtb, 0x05_7F80, 0x05_807F, 0x00_FF00);
    // PCGTH: lane0 0x8000 vs 0x7FFF → 0; lane1 0x7FFF vs 0x8000 → FFFF
    chk(Pmmi::Pcgth, 0x7FFF_8000, 0x8000_7FFF, 0xFFFF_0000);
    // PCGTW: lane0 -2^31 > 2^31-1 no; lane1 2^31-1 > -2^31 yes
    chk(
        Pmmi::Pcgtw,
        0x7FFF_FFFF_8000_0000,
        0x8000_0000_7FFF_FFFF,
        0xFFFF_FFFF_0000_0000,
    );
    chk(Pmmi::Pceqb, 0x1122, 0x1133, 0xFFFF_FFFF_FFFF_FF00);
    chk(Pmmi::Pceqh, 0x0001_0002, 0x0001_0003, 0xFFFF_FFFF_FFFF_0000);
    chk(
        Pmmi::Pceqw,
        0x0000_0005_0000_0006,
        0x0000_0005_0000_0007,
        0xFFFF_FFFF_0000_0000,
    );
    // PMAXW: lane0 max(-2^31, 2^31-1) = 0x7FFFFFFF, lane1 max(1, -1) = 1
    chk(
        Pmmi::Pmaxw,
        0x0000_0001_8000_0000,
        0xFFFF_FFFF_7FFF_FFFF,
        0x0000_0001_7FFF_FFFF,
    );
    chk(
        Pmmi::Pminw,
        0x0000_0001_8000_0000,
        0xFFFF_FFFF_7FFF_FFFF,
        0xFFFF_FFFF_8000_0000,
    );
    // PMAXH: lane0 max(1,-1) = 1, lane1 max(-32768, 32767) = 0x7FFF
    chk(Pmmi::Pmaxh, 0x8000_0001, 0x7FFF_FFFF, 0x7FFF_0001);
    chk(Pmmi::Pminh, 0x8000_0001, 0x7FFF_FFFF, 0x8000_FFFF);
}

#[test]
fn logic_ops() {
    let (a, b) = (0xF0F0_F0F0_F0F0_F0F0, 0xFF00_FF00_FF00_FF00);
    chk(Pmmi::Pand, a, b, 0xF000_F000_F000_F000);
    chk(Pmmi::Por, a, b, 0xFFF0_FFF0_FFF0_FFF0);
    chk(Pmmi::Pxor, a, b, 0x0FF0_0FF0_0FF0_0FF0);
    chk(Pmmi::Pnor, a, b, 0x000F_000F_000F_000F);
}

#[test]
fn rd_equal_to_sources_and_r0_destination() {
    // rd = rs = rt: PSUBW a0, a0, a0 = 0 in both halves.
    let mut c = Cpu::new(&[mm(Pmmi::Psubw, A0, A0, A0), mm(Pmmi::Paddw, A1, A1, A0)]);
    c.set(A0, 0x1234_5678_9ABC_DEF0).set(A1, 7);
    set_hi(&mut c, A0, 0x1111_2222_3333_4444);
    c.ok();
    assert_eq!((c.r(A0), hi_of(&c, A0)), (0, 0));
    c.ok(); // a1 = a1 + 0
    assert_eq!(c.r(A1), 7);

    // rd = r0: nothing is written (both halves of r0 stay 0, all else intact).
    for op in mmi::ALL {
        let mut c = Cpu::new(&[mm(op, 0, A0, A1)]);
        c.set(A0, 0x0123_4567_89AB_CDEF)
            .set(A1, 0x0F0F_0F0F_0F0F_0F0F);
        set_hi(&mut c, A0, 0xFEDC_BA98_7654_3210);
        set_hi(&mut c, A1, 0x1357_9BDF_0246_8ACE);
        let before = c.st.clone();
        c.ok();
        let mut after = c.st.clone();
        // only pc/npc (and the clock, D83) differ
        let rf = c.arch.reg_file();
        for r in [
            pc_port_arch_mips::PC,
            pc_port_arch_mips::NPC,
            pc_port_arch_mips::CLK,
        ] {
            after.set_reg(rf, r, before.reg(r));
        }
        assert_eq!(after, before, "{op:?} rd=r0 changed state");
        assert_eq!((c.r(0), hi_of(&c, 0)), (0, 0));
    }
}

#[test]
fn r0_sources_read_zero_in_both_halves() {
    let a: V = (0x0102_0304_0506_0708, 0x1112_1314_1516_1718);
    for (op, want) in [
        (Pmmi::Paddw, a),
        (Pmmi::Por, a),
        (Pmmi::Pxor, a),
        (Pmmi::Pand, (0, 0)),
        (Pmmi::Pnor, (!a.0, !a.1)),
    ] {
        // Both operand positions; the result is symmetric for these ops.
        for (rs, rt) in [(0, A1), (A1, 0)] {
            let mut c = Cpu::new(&[mm(op, V0, rs, rt)]);
            c.set(A1, a.0);
            set_hi(&mut c, A1, a.1);
            // Garbage in r0's storage must not be read.
            c.st.regs[0] = 0xDEAD_BEEF_DEAD_BEEF;
            set_hi(&mut c, 0, 0xCAFE_F00D_CAFE_F00D);
            c.ok();
            assert_eq!((c.r(V0), hi_of(&c, V0)), want, "{op:?} rs={rs} rt={rt}");
        }
    }
    // PSUBW zero - a: lane-wise negation (rs = r0).
    let mut c = Cpu::new(&[mm(Pmmi::Psubw, V0, 0, A1)]);
    c.set(A1, 0x0000_0001_0000_0002);
    set_hi(&mut c, A1, 0x0000_0003_0000_0004);
    c.st.regs[0] = u64::MAX;
    set_hi(&mut c, 0, u64::MAX);
    c.ok();
    assert_eq!(c.r(V0), 0xFFFF_FFFF_FFFF_FFFE);
    assert_eq!(hi_of(&c, V0), 0xFFFF_FFFD_FFFF_FFFC);
}

// --------------------------------------------------------------- PLZCW

fn plzcw(x: u64, hi_in: u64) -> (u64, u64) {
    let mut c = Cpu::new(&[Op::Plzcw { rd: V0, rs: A0 }]);
    c.set(A0, x).set(V0, 0x5555);
    set_hi(&mut c, A0, 0xAAAA_AAAA_AAAA_AAAA); // not read
    set_hi(&mut c, V0, hi_in);
    c.ok();
    assert_eq!(c.r(A0), x);
    (c.r(V0), hi_of(&c, V0))
}

#[test]
fn plzcw_known_values() {
    let cases: [(u32, u64); 7] = [
        (0x0000_0000, 31),
        (0xFFFF_FFFF, 31),
        (0x0000_0001, 30),
        (0x4000_0000, 0),
        (0x8000_0000, 0),
        (0x0001_0000, 14),
        (0xFFFF_0000, 15),
    ];
    for (w, n) in cases {
        // word in the low position, 0 (count 31) above
        assert_eq!(plzcw(w as u64, 0).0, n | 31 << 32, "low {w:#x}");
        // word in the high position, 0xFFFFFFFF (count 31) below
        assert_eq!(
            plzcw((w as u64) << 32 | 0xFFFF_FFFF, 0).0,
            31 | n << 32,
            "high {w:#x}"
        );
    }
    // Both words at once: 0x00010000 and 0xFFFF0000
    assert_eq!(plzcw(0xFFFF_0000_0001_0000, 0).0, 14 | 15 << 32);
}

#[test]
fn plzcw_keeps_rd_upper_half_and_r0_cases() {
    assert_eq!(plzcw(0, 0x0123_4567_89AB_CDEF).1, 0x0123_4567_89AB_CDEF);
    // rd = r0: no write.
    let mut c = Cpu::new(&[Op::Plzcw { rd: 0, rs: A0 }]);
    c.set(A0, 1);
    c.ok();
    assert_eq!((c.r(0), hi_of(&c, 0)), (0, 0));
    // rs = r0 reads zero (garbage in storage ignored): 31 | 31 << 32.
    let mut c = Cpu::new(&[Op::Plzcw { rd: V0, rs: 0 }]);
    c.st.regs[0] = 0x1234;
    c.ok();
    assert_eq!(c.r(V0), 31 | 31 << 32);
    // rd = rs: PLZCW a0, a0
    let mut c = Cpu::new(&[Op::Plzcw { rd: A0, rs: A0 }]);
    c.set(A0, 0x0000_0001_0000_0000);
    c.ok();
    assert_eq!(c.r(A0), 30 << 32 | 31);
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
}

#[derive(Clone, Copy)]
enum K {
    Add,
    Sub,
    AddS,
    SubS,
    AddU,
    SubU,
    Gt,
    Eq,
    Max,
    Min,
}

/// Independent model: (lane kind, lane bits) or None for the logic ops.
fn model(op: Pmmi) -> Option<(K, u32)> {
    use Pmmi::*;
    Some(match op {
        Paddw => (K::Add, 32),
        Paddh => (K::Add, 16),
        Paddb => (K::Add, 8),
        Psubw => (K::Sub, 32),
        Psubh => (K::Sub, 16),
        Psubb => (K::Sub, 8),
        Paddsw => (K::AddS, 32),
        Paddsh => (K::AddS, 16),
        Paddsb => (K::AddS, 8),
        Psubsw => (K::SubS, 32),
        Psubsh => (K::SubS, 16),
        Psubsb => (K::SubS, 8),
        Padduw => (K::AddU, 32),
        Padduh => (K::AddU, 16),
        Paddub => (K::AddU, 8),
        Psubuw => (K::SubU, 32),
        Psubuh => (K::SubU, 16),
        Psubub => (K::SubU, 8),
        Pcgtw => (K::Gt, 32),
        Pcgth => (K::Gt, 16),
        Pcgtb => (K::Gt, 8),
        Pceqw => (K::Eq, 32),
        Pceqh => (K::Eq, 16),
        Pceqb => (K::Eq, 8),
        Pmaxw => (K::Max, 32),
        Pmaxh => (K::Max, 16),
        Pminw => (K::Min, 32),
        Pminh => (K::Min, 16),
        Pand | Por | Pxor | Pnor => return None,
    })
}

fn reference(op: Pmmi, a: u128, b: u128) -> u128 {
    let Some((k, n)) = model(op) else {
        return match op {
            Pmmi::Pand => a & b,
            Pmmi::Por => a | b,
            Pmmi::Pxor => a ^ b,
            _ => !(a | b),
        };
    };
    let mask: i128 = (1i128 << n) - 1;
    let (smin, smax) = (-(1i128 << (n - 1)), (1i128 << (n - 1)) - 1);
    let mut out = 0u128;
    for i in 0..128 / n {
        let ua = ((a >> (i * n)) as i128) & mask;
        let ub = ((b >> (i * n)) as i128) & mask;
        let sx = |u: i128| if u > smax { u - (1i128 << n) } else { u };
        let (sa, sb) = (sx(ua), sx(ub));
        let r: i128 = match k {
            K::Add => ua + ub,
            K::Sub => ua - ub,
            K::AddS => (sa + sb).clamp(smin, smax),
            K::SubS => (sa - sb).clamp(smin, smax),
            K::AddU => (ua + ub).min(mask),
            K::SubU => (ua - ub).max(0),
            K::Gt => {
                if sa > sb {
                    mask
                } else {
                    0
                }
            }
            K::Eq => {
                if ua == ub {
                    mask
                } else {
                    0
                }
            }
            K::Max => sa.max(sb),
            K::Min => sa.min(sb),
        };
        out |= ((r & mask) as u128) << (i * n);
    }
    out
}

/// A 128-bit value whose lanes (of a random width) are often edge values.
fn rand128(r: &mut Rng) -> u128 {
    let n = [8u32, 16, 32][(r.next() % 3) as usize];
    let mut v = 0u128;
    for i in 0..128 / n {
        let lane: u128 = match r.next() % 8 {
            0 => 0,
            1 => 1,
            2 => (1u128 << n) - 1,
            3 => 1u128 << (n - 1),
            4 => (1u128 << (n - 1)) - 1,
            5 => (1u128 << (n - 1)) + 1,
            _ => (r.next() as u128) & ((1u128 << n) - 1),
        };
        v |= lane << (i * n);
    }
    if r.next().is_multiple_of(8) {
        v = (r.next() as u128) << 64 | r.next() as u128;
    }
    v
}

#[test]
fn property_matches_independent_model() {
    assert_eq!(mmi::ALL.len(), 32);
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    for op in mmi::ALL {
        for _ in 0..400 {
            let (a, b) = (rand128(&mut r), rand128(&mut r));
            // sometimes equal operands
            let b = if r.next().is_multiple_of(16) { a } else { b };
            let got = run_mm(
                op,
                (a as u64, (a >> 64) as u64),
                (b as u64, (b >> 64) as u64),
            );
            let want = reference(op, a, b);
            assert_eq!(
                (got.0 as u128) | (got.1 as u128) << 64,
                want,
                "{op:?} a={a:#034x} b={b:#034x}"
            );
        }
    }
}
