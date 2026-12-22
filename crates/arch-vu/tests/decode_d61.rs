// SPDX-License-Identifier: GPL-3.0-or-later
//! Decoder tests for the D61 lower instructions: hand-written raw words
//! (from the D61 bit layout, not built with an encoder that mirrors the
//! decoder), the cross-check of DIV/SQRT/RSQRT/WAITQ against the EE decoder
//! and the disassembler strings.
//!
//! Layout reminder (lower word): opcode = bits 31..25; special2 words have
//! prefix 0x40 (word bit 31 set), dest 24..21 (fsf = 22..21, ftf = 24..23),
//! ft/it 20..16, fs/is 15..11, code = (bits 10..6) << 2 | (bits 1..0) with
//! funct bits 5..2 = 0b1111. Special2 low 11 bits = (code >> 2) << 6 | 0x3C
//! | (code & 3), e.g. code 0x38 -> 0x3BC, 0x40 -> 0x43C, 0x70 -> 0x73C.

use pc_port_arch_mips::isa::{self as ee, Op};
use pc_port_arch_vu::disasm::{lower_text, pair};
use pc_port_arch_vu::isa::{decode_lower, Cond, Efu, FlagOp, Lower, Rop, VuDiv};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }
}

fn br(cond: Cond, it: u8, is: u8, off: i16, link: bool) -> Lower {
    Lower::Branch {
        cond,
        it,
        is,
        off,
        link,
    }
}

#[test]
fn branch_words() {
    // B (0x20 << 25 = 0x4000_0000).
    assert_eq!(decode_lower(0x4000_000C), br(Cond::Always, 0, 0, 12, false));
    assert_eq!(
        decode_lower(0x4000_03FF),
        br(Cond::Always, 0, 0, 1023, false)
    );
    assert_eq!(
        decode_lower(0x4000_0400),
        br(Cond::Always, 0, 0, -1024, false)
    );
    // offset 0x7FF = -1; it/is garbage (0x1F each) are canonicalised to 0.
    assert_eq!(decode_lower(0x401F_FFFF), br(Cond::Always, 0, 0, -1, false));
    // BAL (0x21 << 25 = 0x4200_0000), it = 15 link; is garbage dropped.
    assert_eq!(decode_lower(0x420F_000C), br(Cond::Always, 15, 0, 12, true));
    assert_eq!(decode_lower(0x420F_180C), br(Cond::Always, 15, 0, 12, true));
    // IBEQ (0x28 << 25 = 0x5000_0000): it = 1, is = 2, off = -3 (0x7FD).
    assert_eq!(decode_lower(0x5001_17FD), br(Cond::Eq, 1, 2, -3, false));
    // IBNE (0x29 << 25 = 0x5200_0000): it = 0x13 -> 3, is = 0x15 -> 5, off 5.
    assert_eq!(decode_lower(0x5213_A805), br(Cond::Ne, 3, 5, 5, false));
    // IBLTZ (0x2C << 25 = 0x5800_0000): it garbage -> 0, is = 2, off = 4.
    assert_eq!(decode_lower(0x581F_1004), br(Cond::Ltz, 0, 2, 4, false));
    // IBGTZ (0x5A00_0000): is = 7, off = -1024.
    assert_eq!(decode_lower(0x5A00_3C00), br(Cond::Gtz, 0, 7, -1024, false));
    // IBLEZ (0x5C00_0000): is = 1, off = 0x7FF = -1.
    assert_eq!(decode_lower(0x5C00_0FFF), br(Cond::Lez, 0, 1, -1, false));
    // IBGEZ (0x5E00_0000): is = 15, off = 2.
    assert_eq!(decode_lower(0x5E00_7802), br(Cond::Gez, 0, 15, 2, false));
}

#[test]
fn jump_words() {
    // JR (0x24 << 25 = 0x4800_0000): is = 15, it and offset bits ignored.
    assert_eq!(
        decode_lower(0x4800_7800),
        Lower::Jump {
            it: 0,
            is: 15,
            link: false
        }
    );
    assert_eq!(
        decode_lower(0x481F_7923),
        Lower::Jump {
            it: 0,
            is: 15,
            link: false
        }
    );
    // JALR (0x25 << 25 = 0x4A00_0000): it = 14, is = 15.
    assert_eq!(
        decode_lower(0x4A0E_7800),
        Lower::Jump {
            it: 14,
            is: 15,
            link: true
        }
    );
}

#[test]
fn div_unit_words() {
    // DIV (0x38 -> low 0x3BC): fs 5, fsf 2 (bits 22..21), ft 7, ftf 3 (24..23).
    assert_eq!(
        decode_lower(0x81C7_2BBC),
        Lower::Div {
            op: VuDiv::Div,
            fs: 5,
            fsf: 2,
            ft: 7,
            ftf: 3
        }
    );
    // SQRT (0x39 -> 0x3BD): ft 9, ftf 1; fs = 0x1F and fsf = 3 are garbage.
    assert_eq!(
        decode_lower(0x80E9_FBBD),
        Lower::Div {
            op: VuDiv::Sqrt,
            fs: 0,
            fsf: 0,
            ft: 9,
            ftf: 1
        }
    );
    // RSQRT (0x3A -> 0x3BE): fs 1, fsf 0, ft 2, ftf 1.
    assert_eq!(
        decode_lower(0x8082_0BBE),
        Lower::Div {
            op: VuDiv::Rsqrt,
            fs: 1,
            fsf: 0,
            ft: 2,
            ftf: 1
        }
    );
    // WAITQ (0x3B -> 0x3BF), with and without garbage fields.
    assert_eq!(decode_lower(0x8000_03BF), Lower::WaitQ);
    assert_eq!(decode_lower(0x81FF_FBBF), Lower::WaitQ);
}

#[test]
fn efu_words() {
    let efu = |op, fs, fsf| Lower::Efu { op, fs, fsf };
    // Vector forms: fsf is canonically 0 even when bits 22..21 are set.
    assert_eq!(decode_lower(0x8000_1F3C), efu(Efu::Esadd, 3, 0));
    assert_eq!(decode_lower(0x8060_1F3C), efu(Efu::Esadd, 3, 0));
    assert_eq!(decode_lower(0x8000_273D), efu(Efu::Ersadd, 4, 0));
    assert_eq!(decode_lower(0x8000_FF3E), efu(Efu::Eleng, 31, 0));
    assert_eq!(decode_lower(0x8000_0F3F), efu(Efu::Erleng, 1, 0));
    assert_eq!(decode_lower(0x8000_177E), efu(Efu::Esum, 2, 0));
    // Scalar forms keep fsf = bits 22..21.
    assert_eq!(decode_lower(0x8040_1FBE), efu(Efu::Ercpr, 3, 2));
    assert_eq!(decode_lower(0x8020_37BC), efu(Efu::Esqrt, 6, 1));
    assert_eq!(decode_lower(0x8060_3FBD), efu(Efu::Ersqrt, 7, 3));
    // ESIN/EATAN/EEXP (0x7C..0x7E, ps2autotests' encoder: 0x7FC/0x7FD/0x7FE)
    // are scalar; EATANxy/EATANxz (0x74/0x75: 0x77C/0x77D) are vector forms.
    assert_eq!(decode_lower(0x8040_0FFC), efu(Efu::Esin, 1, 2));
    assert_eq!(decode_lower(0x8020_17FD), efu(Efu::Eatan, 2, 1));
    assert_eq!(decode_lower(0x8060_1FFE), efu(Efu::Eexp, 3, 3));
    assert_eq!(decode_lower(0x8180_0F7C), efu(Efu::Eatanxy, 1, 0));
    assert_eq!(decode_lower(0x8140_0F7D), efu(Efu::Eatanxz, 1, 0));
    assert_eq!(decode_lower(0x8000_07BF), Lower::WaitP);
    // MFP (0x64 -> 0x67C): dest 14, ft 4.
    assert_eq!(decode_lower(0x81C4_067C), Lower::Mfp { dest: 14, ft: 4 });
}

#[test]
fn r_words() {
    let r = |op, dest, ft, fs, fsf| Lower::R {
        op,
        dest,
        ft,
        fs,
        fsf,
    };
    // RNEXT (0x40 -> 0x43C): dest 15, ft 5; fs garbage -> 0.
    assert_eq!(decode_lower(0x81E5_043C), r(Rop::Rnext, 15, 5, 0, 0));
    assert_eq!(decode_lower(0x81E5_FC3C), r(Rop::Rnext, 15, 5, 0, 0));
    // RGET (0x41 -> 0x43D): dest 8 (x), ft 5.
    assert_eq!(decode_lower(0x8105_043D), r(Rop::Rget, 8, 5, 0, 0));
    // RINIT (0x42 -> 0x43E): fs 6, fsf 1; dest bits 24..23 and ft garbage.
    assert_eq!(decode_lower(0x81BF_343E), r(Rop::Rinit, 0, 0, 6, 1));
    // RXOR (0x43 -> 0x43F): fs 6, fsf 1.
    assert_eq!(decode_lower(0x8020_343F), r(Rop::Rxor, 0, 0, 6, 1));
}

#[test]
fn xtop_words() {
    // XTOP (0x68 -> 0x6BC), XITOP (0x69 -> 0x6BD).
    assert_eq!(
        decode_lower(0x8002_06BC),
        Lower::Xtop { it: 2, itop: false }
    );
    assert_eq!(
        decode_lower(0x801F_06BC),
        Lower::Xtop {
            it: 15,
            itop: false
        }
    );
    assert_eq!(decode_lower(0x8003_06BD), Lower::Xtop { it: 3, itop: true });
}

#[test]
fn flag_words() {
    let fl = |op, it, is, imm| Lower::Flag { op, it, is, imm };
    // Clip ops: imm24 = bits 23..0, no register fields.
    assert_eq!(decode_lower(0x2012_3456), fl(FlagOp::Fceq, 0, 0, 0x12_3456));
    assert_eq!(
        decode_lower(0x22FF_FFFF),
        fl(FlagOp::Fcset, 0, 0, 0xFF_FFFF)
    );
    assert_eq!(decode_lower(0x2400_0001), fl(FlagOp::Fcand, 0, 0, 1));
    assert_eq!(decode_lower(0x26AB_CDEF), fl(FlagOp::Fcor, 0, 0, 0xAB_CDEF));
    // FCGET (0x1C << 25 = 0x3800_0000): it = 3; trailing bits ignored.
    assert_eq!(decode_lower(0x3803_0000), fl(FlagOp::Fcget, 3, 0, 0));
    assert_eq!(decode_lower(0x3803_0ABC), fl(FlagOp::Fcget, 3, 0, 0));
    // Status ops: imm12 = bit 21 << 11 | bits 10..0. FSEQ it 3, bit 21 set.
    assert_eq!(decode_lower(0x2823_00FF), fl(FlagOp::Fseq, 3, 0, 0x8FF));
    assert_eq!(decode_lower(0x2A20_07C0), fl(FlagOp::Fsset, 0, 0, 0xFC0));
    assert_eq!(decode_lower(0x2C03_003F), fl(FlagOp::Fsand, 3, 0, 0x03F));
    assert_eq!(decode_lower(0x2C24_07FF), fl(FlagOp::Fsand, 4, 0, 0xFFF));
    assert_eq!(decode_lower(0x2E03_003F), fl(FlagOp::Fsor, 3, 0, 0x03F));
    // MAC ops: it 3, is 4, imm unused (0).
    assert_eq!(decode_lower(0x3003_2000), fl(FlagOp::Fmeq, 3, 4, 0));
    assert_eq!(decode_lower(0x3403_2000), fl(FlagOp::Fmand, 3, 4, 0));
    assert_eq!(decode_lower(0x3603_2000), fl(FlagOp::Fmor, 3, 4, 0));
    // it = 0x13 -> 3, is = 0x14 -> 4 (4-bit register fields).
    assert_eq!(decode_lower(0x3013_A000), fl(FlagOp::Fmeq, 3, 4, 0));
}

#[test]
fn unimplemented_words_stay_unimplemented() {
    for w in [
        0x8000_0FFF, // special2 0x7F (unused)
        0x8000_0F7F, // special2 0x77 (unused)
        0x3200_0000, // opcode 0x19 (gap between FMEQ.. and FMAND)
    ] {
        assert_eq!(decode_lower(w), Lower::Unimplemented(w), "{w:#010x}");
    }
}

/// Lower word of a special2 code with the given register fields.
fn sp2(code: u32, dest: u32, t: u32, s: u32) -> u32 {
    0x8000_0000 | dest << 21 | t << 16 | s << 11 | (code >> 2) << 6 | 0x3C | (code & 3)
}

#[test]
fn div_and_waitq_match_the_ee_decoder() {
    let mut rng = Rng(0x0D61_0D61_1234_5678);
    for _ in 0..400 {
        let (dest, t, s) = (rng.next() & 15, rng.next() & 31, rng.next() & 31);
        for code in [0x38u32, 0x39, 0x3A, 0x3B] {
            let w = sp2(code, dest, t, s);
            let e = ee::decode(0x4A00_0000 | (w & 0x01FF_FFFF));
            match (decode_lower(w), e) {
                (
                    Lower::Div {
                        op,
                        fs,
                        fsf,
                        ft,
                        ftf,
                    },
                    Op::VuDiv {
                        op: eop,
                        fs: efs,
                        fsf: efsf,
                        ft: eft,
                        ftf: eftf,
                    },
                ) => {
                    assert_eq!(
                        (op, fs, fsf, ft, ftf),
                        (eop, efs, efsf, eft, eftf),
                        "{w:#010x}"
                    );
                    assert_eq!(
                        op,
                        [VuDiv::Div, VuDiv::Sqrt, VuDiv::Rsqrt][code as usize - 0x38]
                    );
                }
                (Lower::WaitQ, Op::VuNop { waitq: true }) => assert_eq!(code, 0x3B),
                (v, e) => panic!("{w:#010x}: VU {v:?} vs EE {e:?}"),
            }
        }
    }
}

#[test]
fn disasm_strings() {
    let t = |w: u32| lower_text(&decode_lower(w));
    assert_eq!(t(0x4000_000C), "b 12");
    assert_eq!(t(0x420F_000C), "bal vi15, 12");
    assert_eq!(t(0x5001_17FD), "ibeq vi1, vi2, -3");
    assert_eq!(t(0x581F_1004), "ibltz vi2, 4");
    assert_eq!(t(0x4A0E_7800), "jalr vi14, vi15");
    assert_eq!(t(0x81C7_2BBC), "div q, vf5z, vf7w");
    assert_eq!(t(0x80E9_FBBD), "sqrt q, vf9y");
    assert_eq!(t(0x8000_03BF), "waitq");
    assert_eq!(t(0x8040_1FBE), "ercpr p, vf3z");
    assert_eq!(t(0x8000_1F3C), "esadd p, vf3");
    assert_eq!(t(0x81C4_067C), "mfp.xyz vf4, p");
    assert_eq!(t(0x8105_043D), "rget.x vf5, r");
    assert_eq!(t(0x81BF_343E), "rinit r, vf6y");
    assert_eq!(t(0x2012_3456), "fceq vi1, 0x123456");
    assert_eq!(t(0x2823_00FF), "fseq vi3, 0x8ff");
    assert_eq!(t(0x3003_2000), "fmeq vi3, vi4");
    assert_eq!(t(0x8003_06BD), "xitop vi3");
    assert_eq!(t(0x8000_0EFC), "xgkick vi1");
    assert_eq!(t(0x8000_0FFC), "esin p, vf1x");
    assert_eq!(t(0x8000_0F7D), "eatanxz p, vf1");
    assert_eq!(t(0x8000_0FFF), "lower? 0x80000fff");
    // A full pair (upper = canonical NOP, E bit set).
    assert_eq!(
        pair(0x5001_17FD, 0x4000_02FF),
        "nop | ibeq vi1, vi2, -3 [e]"
    );
}
