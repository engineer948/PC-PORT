// SPDX-License-Identifier: GPL-3.0-or-later
//! Disassembler for VU micro-mode instruction pairs (VU assembler style:
//! lowercase mnemonic, destination mask as `.xyzw` suffix).
//!
//! Lower words print as their operation (D60), `loi <hex>` (I bit set: the
//! lower word is the I immediate) or `lower? <hex>` (not implemented yet).

use crate::isa::{
    decode_lower, decode_upper, Lower, UnOp, Upper, VuArith, VuSrc, BIT_D, BIT_E, BIT_I, BIT_M,
    BIT_T,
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
        // Placeholder until the D61 mnemonics are added.
        other => format!("{other:?}"),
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
}
