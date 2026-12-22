// SPDX-License-Identifier: GPL-3.0-or-later
//! Disassembler for VU micro-mode instruction pairs (VU assembler style:
//! lowercase mnemonic, destination mask as `.xyzw` suffix).
//!
//! Lower words print as their operation (D60, D61: moves, integer ALU,
//! loads/stores, branches with the signed pair offset as decoded, FDIV unit,
//! EFU/P, R and flag ops, XTOP/XITOP, XGKICK), `loi <hex>` (I bit set: the lower word
//! is the I immediate) or `lower? <hex>` (not implemented: ESIN,
//! EATAN*, EEXP, reserved codes).

use crate::isa::{
    decode_lower, decode_upper, Cond, Efu, FlagOp, Lower, Rop, UnOp, Upper, VuArith, VuDiv, VuSrc,
    BIT_D, BIT_E, BIT_I, BIT_M, BIT_T,
};
use pc_port_ir::ps2vu::FIX_SHIFTS;

const LANES: [&str; 4] = ["x", "y", "z", "w"];

/// `.xyzw` style suffix of a destination mask (x = bit 3 .. w = bit 0).
/// An empty mask prints as `.none`.
fn dest_suffix(dest: u8) -> String {
    if dest & 15 == 0 {
        return ".none".to_string();
    }
    let s: String = LANES
        .iter()
        .enumerate()
        .filter(|(i, _)| dest & (8 >> i) != 0)
        .map(|(_, c)| *c)
        .collect();
    format!(".{s}")
}

/// Mnemonic of an arithmetic form: `add`, `addx`, `addi`, `addq`, `adda`,
/// `addax`, `mula`, `opmula`, `opmsub`, `max`, `mini`, ...
fn arith_name(op: VuArith, src: VuSrc, acc: bool) -> String {
    let base = match op {
        VuArith::Add => "add",
        VuArith::Sub => "sub",
        VuArith::Mul => "mul",
        VuArith::Madd => "madd",
        VuArith::Msub => "msub",
        VuArith::Op => return if acc { "opmula" } else { "opmsub" }.to_string(),
        VuArith::Max => "max",
        VuArith::Min => "mini",
    };
    let a = if acc { "a" } else { "" };
    let s = match src {
        VuSrc::Vec => "",
        VuSrc::Bc(b) => LANES[b as usize & 3],
        VuSrc::I => "i",
        VuSrc::Q => "q",
    };
    format!("{base}{a}{s}")
}

/// Disassembles a decoded upper instruction (flag bits are not part of it).
pub fn upper(u: &Upper) -> String {
    match *u {
        Upper::Arith {
            op,
            src,
            acc,
            dest,
            fd,
            fs,
            ft,
        } => {
            let name = arith_name(op, src, acc);
            let d = dest_suffix(dest);
            let first = if acc {
                "acc".to_string()
            } else {
                format!("vf{fd}")
            };
            let t = match src {
                VuSrc::Vec => format!("vf{ft}"),
                VuSrc::Bc(b) => format!("vf{ft}{}", LANES[b as usize & 3]),
                VuSrc::I => "i".to_string(),
                VuSrc::Q => "q".to_string(),
            };
            format!("{name}{d} {first}, vf{fs}, {t}")
        }
        Upper::Un { op, dest, ft, fs } => {
            let name = match op {
                UnOp::Itof(n) => format!("itof{}", FIX_SHIFTS[n as usize & 3]),
                UnOp::Ftoi(n) => format!("ftoi{}", FIX_SHIFTS[n as usize & 3]),
                UnOp::Abs => "abs".to_string(),
            };
            format!("{name}{} vf{ft}, vf{fs}", dest_suffix(dest))
        }
        Upper::Clip { fs, ft } => format!("clipw.xyz vf{fs}, vf{ft}w"),
        Upper::Nop => "nop".to_string(),
        Upper::Reserved(w) => format!("upper? {w:#010x}"),
    }
}

/// Disassembles a lower instruction (D60).
pub fn lower_text(l: &Lower) -> String {
    use crate::isa::{Ialu, Step};
    let d = |dest: u8| dest_suffix(dest);
    let inc = |step: Step, n: u8| match step {
        Step::PostInc => format!("(vi{n}++)"),
        Step::PreDec => format!("(--vi{n})"),
    };
    match *l {
        Lower::Nop => "nop".to_string(),
        Lower::Move { dest, ft, fs } => format!("move{} vf{ft}, vf{fs}", d(dest)),
        Lower::Mr32 { dest, ft, fs } => format!("mr32{} vf{ft}, vf{fs}", d(dest)),
        Lower::Mtir { it, fs, fsf } => format!("mtir vi{it}, vf{fs}{}", LANES[fsf as usize & 3]),
        Lower::Mfir { dest, ft, is } => format!("mfir{} vf{ft}, vi{is}", d(dest)),
        Lower::Ialu { op, id, is, it } => {
            let m = match op {
                Ialu::Add => "iadd",
                Ialu::Sub => "isub",
                Ialu::And => "iand",
                Ialu::Or => "ior",
            };
            format!("{m} vi{id}, vi{is}, vi{it}")
        }
        Lower::Iaddi { it, is, imm } => format!("iaddi vi{it}, vi{is}, {imm}"),
        Lower::Iaddiu { it, is, imm, sub } => {
            let m = if sub { "isubiu" } else { "iaddiu" };
            format!("{m} vi{it}, vi{is}, {imm:#x}")
        }
        Lower::Lq { dest, ft, is, imm } => format!("lq{} vf{ft}, {imm}(vi{is})", d(dest)),
        Lower::Sq { dest, fs, it, imm } => format!("sq{} vf{fs}, {imm}(vi{it})", d(dest)),
        Lower::Lqx { step, dest, ft, is } => {
            let m = if step == Step::PostInc { "lqi" } else { "lqd" };
            format!("{m}{} vf{ft}, {}", d(dest), inc(step, is))
        }
        Lower::Sqx { step, dest, fs, it } => {
            let m = if step == Step::PostInc { "sqi" } else { "sqd" };
            format!("{m}{} vf{fs}, {}", d(dest), inc(step, it))
        }
        Lower::Ilw { dest, it, is, imm } => format!("ilw{} vi{it}, {imm}(vi{is})", d(dest)),
        Lower::Isw { dest, it, is, imm } => format!("isw{} vi{it}, {imm}(vi{is})", d(dest)),
        Lower::Unimplemented(w) => format!("lower? {w:#010x}"),
        Lower::Branch {
            cond,
            it,
            is,
            off,
            link,
        } => match (cond, link) {
            (Cond::Always, false) => format!("b {off}"),
            (Cond::Always, true) => format!("bal vi{it}, {off}"),
            (Cond::Eq, _) => format!("ibeq vi{it}, vi{is}, {off}"),
            (Cond::Ne, _) => format!("ibne vi{it}, vi{is}, {off}"),
            (Cond::Ltz, _) => format!("ibltz vi{is}, {off}"),
            (Cond::Gtz, _) => format!("ibgtz vi{is}, {off}"),
            (Cond::Lez, _) => format!("iblez vi{is}, {off}"),
            (Cond::Gez, _) => format!("ibgez vi{is}, {off}"),
        },
        Lower::Jump { it, is, link } => {
            if link {
                format!("jalr vi{it}, vi{is}")
            } else {
                format!("jr vi{is}")
            }
        }
        Lower::Div {
            op,
            fs,
            fsf,
            ft,
            ftf,
        } => {
            let (ft_s, ftf_s) = (ft, LANES[ftf as usize & 3]);
            match op {
                VuDiv::Div => format!("div q, vf{fs}{}, vf{ft_s}{ftf_s}", LANES[fsf as usize & 3]),
                VuDiv::Sqrt => format!("sqrt q, vf{ft_s}{ftf_s}"),
                VuDiv::Rsqrt => {
                    format!(
                        "rsqrt q, vf{fs}{}, vf{ft_s}{ftf_s}",
                        LANES[fsf as usize & 3]
                    )
                }
            }
        }
        Lower::WaitQ => "waitq".to_string(),
        Lower::Efu { op, fs, fsf } => {
            let m = match op {
                Efu::Esadd => "esadd",
                Efu::Ersadd => "ersadd",
                Efu::Eleng => "eleng",
                Efu::Erleng => "erleng",
                Efu::Esum => "esum",
                Efu::Ercpr => "ercpr",
                Efu::Esqrt => "esqrt",
                Efu::Ersqrt => "ersqrt",
                Efu::Esin => "esin",
                Efu::Eatan => "eatan",
                Efu::Eexp => "eexp",
                Efu::Eatanxy => "eatanxy",
                Efu::Eatanxz => "eatanxz",
            };
            if op.scalar() {
                format!("{m} p, vf{fs}{}", LANES[fsf as usize & 3])
            } else {
                format!("{m} p, vf{fs}")
            }
        }
        Lower::Mfp { dest, ft } => format!("mfp{} vf{ft}, p", d(dest)),
        Lower::WaitP => "waitp".to_string(),
        Lower::R {
            op,
            dest,
            ft,
            fs,
            fsf,
        } => match op {
            Rop::Rnext => format!("rnext{} vf{ft}, r", d(dest)),
            Rop::Rget => format!("rget{} vf{ft}, r", d(dest)),
            Rop::Rinit => format!("rinit r, vf{fs}{}", LANES[fsf as usize & 3]),
            Rop::Rxor => format!("rxor r, vf{fs}{}", LANES[fsf as usize & 3]),
        },
        Lower::Flag { op, it, is, imm } => match op {
            FlagOp::Fceq => format!("fceq vi1, {imm:#x}"),
            FlagOp::Fcset => format!("fcset {imm:#x}"),
            FlagOp::Fcand => format!("fcand vi1, {imm:#x}"),
            FlagOp::Fcor => format!("fcor vi1, {imm:#x}"),
            FlagOp::Fcget => format!("fcget vi{it}"),
            FlagOp::Fseq => format!("fseq vi{it}, {imm:#x}"),
            FlagOp::Fsset => format!("fsset {imm:#x}"),
            FlagOp::Fsand => format!("fsand vi{it}, {imm:#x}"),
            FlagOp::Fsor => format!("fsor vi{it}, {imm:#x}"),
            FlagOp::Fmeq => format!("fmeq vi{it}, vi{is}"),
            FlagOp::Fmand => format!("fmand vi{it}, vi{is}"),
            FlagOp::Fmor => format!("fmor vi{it}, vi{is}"),
        },
        Lower::Xgkick { is } => format!("xgkick vi{is}"),
        Lower::Xtop { it, itop } => {
            format!("{} vi{it}", if itop { "xitop" } else { "xtop" })
        }
    }
}

/// Disassembles a pair as `"<upper> | <lower>"` followed by the markers
/// `[e]`, `[m]`, `[d]`, `[t]` for the set flag bits of the upper word.
pub fn pair(lower: u32, upper_word: u32) -> String {
    let u = upper(&decode_upper(upper_word));
    let l = if upper_word & BIT_I != 0 {
        format!("loi {lower:#010x}")
    } else {
        lower_text(&decode_lower(lower))
    };
    let mut s = format!("{u} | {l}");
    for (bit, mark) in [
        (BIT_E, "[e]"),
        (BIT_M, "[m]"),
        (BIT_D, "[d]"),
        (BIT_T, "[t]"),
    ] {
        if upper_word & bit != 0 {
            s.push(' ');
            s.push_str(mark);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isa::{arith, encode_upper, LOWER_NOP};

    fn up(op: VuArith, src: VuSrc, acc: bool, dest: u8, fd: u8, fs: u8, ft: u8) -> String {
        upper(&arith(op, src, acc, dest, fd, fs, ft))
    }

    #[test]
    fn arith_forms_print() {
        use VuArith::*;
        assert_eq!(
            up(Add, VuSrc::I, false, 15, 2, 1, 0),
            "addi.xyzw vf2, vf1, i"
        );
        assert_eq!(
            up(Mul, VuSrc::Bc(0), true, 1, 0, 1, 2),
            "mulax.w acc, vf1, vf2x"
        );
        assert_eq!(
            up(Op, VuSrc::Vec, true, 14, 0, 1, 2),
            "opmula.xyz acc, vf1, vf2"
        );
        assert_eq!(
            up(Op, VuSrc::Vec, false, 14, 3, 1, 2),
            "opmsub.xyz vf3, vf1, vf2"
        );
        assert_eq!(
            up(Add, VuSrc::Vec, true, 15, 0, 4, 5),
            "adda.xyzw acc, vf4, vf5"
        );
        assert_eq!(up(Sub, VuSrc::Q, false, 10, 9, 8, 0), "subq.xz vf9, vf8, q");
        assert_eq!(
            up(Madd, VuSrc::Bc(3), false, 15, 10, 11, 12),
            "maddw.xyzw vf10, vf11, vf12w"
        );
        assert_eq!(up(Min, VuSrc::I, false, 4, 1, 2, 0), "minii.y vf1, vf2, i");
        assert_eq!(
            up(Max, VuSrc::Vec, false, 0, 1, 2, 3),
            "max.none vf1, vf2, vf3"
        );
    }

    #[test]
    fn unary_clip_nop_print() {
        let un = |op, dest, ft, fs| upper(&Upper::Un { op, dest, ft, fs });
        assert_eq!(un(UnOp::Itof(1), 15, 1, 2), "itof4.xyzw vf1, vf2");
        assert_eq!(un(UnOp::Ftoi(3), 8, 7, 6), "ftoi15.x vf7, vf6");
        assert_eq!(un(UnOp::Abs, 5, 3, 4), "abs.yw vf3, vf4");
        assert_eq!(upper(&Upper::Clip { fs: 1, ft: 2 }), "clipw.xyz vf1, vf2w");
        assert_eq!(upper(&Upper::Nop), "nop");
        assert_eq!(upper(&Upper::Reserved(0x30)), "upper? 0x00000030");
    }

    #[test]
    fn pair_prints_lower_and_flags() {
        let addi = encode_upper(&arith(VuArith::Add, VuSrc::I, false, 15, 2, 1, 0));
        assert_eq!(addi, 0x01E0_08A2);
        assert_eq!(pair(LOWER_NOP, addi), "addi.xyzw vf2, vf1, i | nop");
        assert_eq!(
            pair(LOWER_NOP, addi | BIT_E | BIT_M),
            "addi.xyzw vf2, vf1, i | nop [e] [m]"
        );
        assert_eq!(
            pair(0x3F00_0000, 0x0000_02FF | BIT_I),
            "nop | loi 0x3f000000"
        );
        assert_eq!(
            pair(0xFE00_0000, 0x0000_02FF | BIT_D | BIT_T),
            "nop | lower? 0xfe000000 [d] [t]"
        );
        assert_eq!(pair(LOWER_NOP, 0x30), "upper? 0x00000030 | nop");
    }

    #[test]
    fn d61_lower_forms_print() {
        let t = |l: Lower| lower_text(&l);
        let br = |cond, it, is, off, link| Lower::Branch {
            cond,
            it,
            is,
            off,
            link,
        };
        assert_eq!(t(br(Cond::Always, 0, 0, 12, false)), "b 12");
        assert_eq!(t(br(Cond::Always, 15, 0, 12, true)), "bal vi15, 12");
        assert_eq!(t(br(Cond::Eq, 1, 2, -3, false)), "ibeq vi1, vi2, -3");
        assert_eq!(t(br(Cond::Ne, 1, 2, 5, false)), "ibne vi1, vi2, 5");
        assert_eq!(t(br(Cond::Ltz, 0, 2, 4, false)), "ibltz vi2, 4");
        assert_eq!(t(br(Cond::Gtz, 0, 2, 4, false)), "ibgtz vi2, 4");
        assert_eq!(t(br(Cond::Lez, 0, 2, 4, false)), "iblez vi2, 4");
        assert_eq!(t(br(Cond::Gez, 0, 7, -1024, false)), "ibgez vi7, -1024");
        assert_eq!(
            t(Lower::Jump {
                it: 0,
                is: 15,
                link: false
            }),
            "jr vi15"
        );
        assert_eq!(
            t(Lower::Jump {
                it: 14,
                is: 15,
                link: true
            }),
            "jalr vi14, vi15"
        );
        let dv = |op, fs, fsf, ft, ftf| {
            t(Lower::Div {
                op,
                fs,
                fsf,
                ft,
                ftf,
            })
        };
        assert_eq!(dv(VuDiv::Div, 1, 0, 2, 1), "div q, vf1x, vf2y");
        assert_eq!(dv(VuDiv::Sqrt, 0, 0, 2, 3), "sqrt q, vf2w");
        assert_eq!(dv(VuDiv::Rsqrt, 1, 0, 2, 1), "rsqrt q, vf1x, vf2y");
        assert_eq!(t(Lower::WaitQ), "waitq");
        let ef = |op, fs, fsf| t(Lower::Efu { op, fs, fsf });
        assert_eq!(ef(Efu::Esadd, 3, 0), "esadd p, vf3");
        assert_eq!(ef(Efu::Esum, 3, 0), "esum p, vf3");
        assert_eq!(ef(Efu::Ercpr, 3, 2), "ercpr p, vf3z");
        assert_eq!(ef(Efu::Ersqrt, 3, 2), "ersqrt p, vf3z");
        assert_eq!(ef(Efu::Esin, 1, 2), "esin p, vf1z");
        assert_eq!(ef(Efu::Eatan, 1, 0), "eatan p, vf1x");
        assert_eq!(ef(Efu::Eexp, 4, 3), "eexp p, vf4w");
        assert_eq!(ef(Efu::Eatanxy, 5, 0), "eatanxy p, vf5");
        assert_eq!(ef(Efu::Eatanxz, 5, 0), "eatanxz p, vf5");
        assert_eq!(t(Lower::Mfp { dest: 14, ft: 4 }), "mfp.xyz vf4, p");
        assert_eq!(t(Lower::WaitP), "waitp");
        let r = |op, dest, ft, fs, fsf| {
            t(Lower::R {
                op,
                dest,
                ft,
                fs,
                fsf,
            })
        };
        assert_eq!(r(Rop::Rnext, 15, 5, 0, 0), "rnext.xyzw vf5, r");
        assert_eq!(r(Rop::Rget, 8, 5, 0, 0), "rget.x vf5, r");
        assert_eq!(r(Rop::Rinit, 0, 0, 6, 1), "rinit r, vf6y");
        assert_eq!(r(Rop::Rxor, 0, 0, 6, 1), "rxor r, vf6y");
        let fl = |op, it, is, imm| t(Lower::Flag { op, it, is, imm });
        assert_eq!(fl(FlagOp::Fceq, 0, 0, 0x123456), "fceq vi1, 0x123456");
        assert_eq!(fl(FlagOp::Fcset, 0, 0, 0xABCDEF), "fcset 0xabcdef");
        assert_eq!(fl(FlagOp::Fcand, 0, 0, 0x1), "fcand vi1, 0x1");
        assert_eq!(fl(FlagOp::Fcor, 0, 0, 0xFFFFFF), "fcor vi1, 0xffffff");
        assert_eq!(fl(FlagOp::Fcget, 3, 0, 0), "fcget vi3");
        assert_eq!(fl(FlagOp::Fseq, 3, 0, 0x8FF), "fseq vi3, 0x8ff");
        assert_eq!(fl(FlagOp::Fsset, 0, 0, 0xFC0), "fsset 0xfc0");
        assert_eq!(fl(FlagOp::Fsand, 3, 0, 0x3F), "fsand vi3, 0x3f");
        assert_eq!(fl(FlagOp::Fsor, 3, 0, 0x3F), "fsor vi3, 0x3f");
        assert_eq!(fl(FlagOp::Fmeq, 3, 4, 0), "fmeq vi3, vi4");
        assert_eq!(fl(FlagOp::Fmand, 3, 4, 0), "fmand vi3, vi4");
        assert_eq!(fl(FlagOp::Fmor, 3, 4, 0), "fmor vi3, vi4");
        assert_eq!(t(Lower::Xgkick { is: 5 }), "xgkick vi5");
        assert_eq!(t(Lower::Xtop { it: 2, itop: false }), "xtop vi2");
        assert_eq!(t(Lower::Xtop { it: 2, itop: true }), "xitop vi2");
    }
}
