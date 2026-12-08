// SPDX-License-Identifier: GPL-3.0-or-later
//! VU micro-mode instruction pairs (D59).
//!
//! A pair is 64 bits: the lower instruction in the low word (address + 0),
//! the upper instruction in the high word (address + 4). Upper word:
//!
//! ```text
//! 31 I  30 E  29 M  28 D  27 T  (26..25 unused)  24..21 dest  20..16 ft
//! 15..11 fs  10..6 fd  5..0 funct
//! ```
//!
//! The upper encoding below bit 25 is the same as the EE's COP2 macro
//! instructions with the CO bit set (D51/D54): funct 0x00..0x2F = fd forms,
//! funct 0x3C..0x3F = ACC/unary forms indexed by `((w >> 6) & 31) << 2 |
//! (w & 3)`. Encodings are from memory of public VU descriptions,
//! UNVERIFIED (Ghidra EE spec check = SCHEDULE 7); a test cross-checks this
//! independent table against the EE decoder of `arch-mips`.
//!
//! Fields order of the unary forms (ITOF/FTOI/ABS): `ft` = destination,
//! `fs` = source, like macro mode.

pub use pc_port_ir::ps2vu::{VuArith, VuSrc};

/// Upper-word flag bits.
pub const BIT_I: u32 = 1 << 31;
pub const BIT_E: u32 = 1 << 30;
pub const BIT_M: u32 = 1 << 29;
pub const BIT_D: u32 = 1 << 28;
pub const BIT_T: u32 = 1 << 27;
/// Destination mask x|y|z (CLIP, OPMULA/OPMSUB only decode with it).
pub const DEST_XYZ: u8 = 0b1110;
/// The canonical lower NOP (`MOVE.0 vf0, vf0` encoding, D59).
pub const LOWER_NOP: u32 = 0x8000_033C;

/// Unary upper operations (ft.dest = f(fs)).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnOp {
    /// ITOF0/4/12/15 (index into `ps2vu::FIX_SHIFTS`).
    Itof(u8),
    /// FTOI0/4/12/15.
    Ftoi(u8),
    Abs,
}

/// A decoded upper instruction (flag bits are not part of it).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Upper {
    /// ADD/SUB/MUL/MADD/MSUB/MAX/MINI/OPMSUB and the ACC forms
    /// (`acc` = writes ACC: ADDA, …, OPMULA). Canonical: `fd` = 0 for ACC
    /// forms, `ft` = 0 for I/Q forms.
    Arith {
        op: VuArith,
        src: VuSrc,
        acc: bool,
        dest: u8,
        fd: u8,
        fs: u8,
        ft: u8,
    },
    Un {
        op: UnOp,
        dest: u8,
        ft: u8,
        fs: u8,
    },
    /// CLIPw.xyz fs, ft.
    Clip {
        fs: u8,
        ft: u8,
    },
    Nop,
    /// Not a valid upper instruction (low 27 bits, flags stripped).
    Reserved(u32),
}

/// Integer ALU operations of the lower unit (16-bit, wrapping).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ialu {
    Add,
    Sub,
    And,
    Or,
}

/// Address update of the LQI/SQI/LQD/SQD forms.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Step {
    /// Access at vi, then vi += 1 (LQI/SQI).
    PostInc,
    /// vi -= 1, then access at vi (LQD/SQD).
    PreDec,
}

/// A decoded lower instruction (D60). Field names follow the hardware
/// fields: `ft` bits 20..16, `fs` 15..11, `it` 20..16, `is` 15..11, `id`
/// 10..6. Branches, the divide unit, EFU, R ops, flag ops and XGKICK are
/// not implemented yet (SCHEDULE 4 rest) and decode as `Unimplemented`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lower {
    /// The canonical NOP word (`MOVE.0 vf0, vf0`).
    Nop,
    Move {
        dest: u8,
        ft: u8,
        fs: u8,
    },
    /// ft.x = fs.y, ft.y = fs.z, ft.z = fs.w, ft.w = fs.x.
    Mr32 {
        dest: u8,
        ft: u8,
        fs: u8,
    },
    /// vi[it] = low 16 bits of fs.fsf.
    Mtir {
        it: u8,
        fs: u8,
        fsf: u8,
    },
    /// ft.dest = sign-extended vi[is].
    Mfir {
        dest: u8,
        ft: u8,
        is: u8,
    },
    Ialu {
        op: Ialu,
        id: u8,
        is: u8,
        it: u8,
    },
    /// vi[it] = vi[is] + imm (5-bit signed).
    Iaddi {
        it: u8,
        is: u8,
        imm: i8,
    },
    /// vi[it] = vi[is] ± imm (15-bit unsigned); `sub` = ISUBIU.
    Iaddiu {
        it: u8,
        is: u8,
        imm: u16,
        sub: bool,
    },
    /// ft.dest = data[(vi[is] + imm) * 16].
    Lq {
        dest: u8,
        ft: u8,
        is: u8,
        imm: i16,
    },
    /// data[(vi[it] + imm) * 16] (dest lanes) = fs.
    Sq {
        dest: u8,
        fs: u8,
        it: u8,
        imm: i16,
    },
    /// LQI/LQD: ft.dest = data[vi[is] * 16] with the address update.
    Lqx {
        step: Step,
        dest: u8,
        ft: u8,
        is: u8,
    },
    /// SQI/SQD: data[vi[it] * 16] = fs with the address update.
    Sqx {
        step: Step,
        dest: u8,
        fs: u8,
        it: u8,
    },
    /// ILW/ILWR: vi[it] = low 16 bits of the word of the first dest lane at
    /// qword (vi[is] + imm).
    Ilw {
        dest: u8,
        it: u8,
        is: u8,
        imm: i16,
    },
    /// ISW/ISWR: every dest lane word at qword (vi[is] + imm) = vi[it]
    /// zero-extended.
    Isw {
        dest: u8,
        it: u8,
        is: u8,
        imm: i16,
    },
    Unimplemented(u32),
}

/// Every upper arithmetic form: (op, src, acc). MAX/MINI exist only as fd
/// forms without Q; OPMULA/OPMSUB only as vector forms.
pub fn arith_forms() -> Vec<(VuArith, VuSrc, bool)> {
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
    for op in [Max, Min] {
        v.push((op, VuSrc::Vec, false));
        v.extend((0..4).map(|b| (op, VuSrc::Bc(b), false)));
        v.push((op, VuSrc::I, false));
    }
    v
}

/// 6-bit code of an arithmetic form (same number in the fd and ACC tables).
pub fn arith_code(op: VuArith, src: VuSrc) -> Option<u32> {
    use VuArith::*;
    // (bc base, q, i, vector)
    let (bc, q, i, v) = match op {
        Add => (0x00, Some(0x20), 0x22, 0x28),
        Sub => (0x04, Some(0x24), 0x26, 0x2C),
        Madd => (0x08, Some(0x21), 0x23, 0x29),
        Msub => (0x0C, Some(0x25), 0x27, 0x2D),
        Max => (0x10, None, 0x1D, 0x2B),
        Min => (0x14, None, 0x1F, 0x2F),
        Mul => (0x18, Some(0x1C), 0x1E, 0x2A),
        Op => return (src == VuSrc::Vec).then_some(0x2E),
    };
    match src {
        VuSrc::Bc(b) => Some(bc + (b as u32 & 3)),
        VuSrc::Q => q,
        VuSrc::I => Some(i),
        VuSrc::Vec => Some(v),
    }
}

fn field(w: u32, sh: u32) -> u8 {
    ((w >> sh) & 31) as u8
}

/// Canonical `Upper::Arith` (unused register fields zeroed).
pub fn arith(op: VuArith, src: VuSrc, acc: bool, dest: u8, fd: u8, fs: u8, ft: u8) -> Upper {
    Upper::Arith {
        op,
        src,
        acc,
        dest: dest & 15,
        fd: if acc { 0 } else { fd & 31 },
        fs: fs & 31,
        ft: if matches!(src, VuSrc::I | VuSrc::Q) {
            0
        } else {
            ft & 31
        },
    }
}

/// Decodes an upper word (flag bits 31..25 ignored).
pub fn decode_upper(w: u32) -> Upper {
    let funct = w & 0x3F;
    let dest = ((w >> 21) & 15) as u8;
    let (fd, fs, ft) = (field(w, 6), field(w, 11), field(w, 16));
    let acc = funct >= 0x3C;
    let code = if acc {
        (((w >> 6) & 31) << 2) | (funct & 3)
    } else {
        funct
    };
    let found = arith_forms()
        .into_iter()
        .filter(|f| f.2 == acc)
        .find(|&(op, src, _)| arith_code(op, src) == Some(code));
    if let Some((op, src, _)) = found {
        if op == VuArith::Op && dest != DEST_XYZ {
            return Upper::Reserved(w & 0x07FF_FFFF);
        }
        return arith(op, src, acc, dest, fd, fs, ft);
    }
    if acc {
        let un = |op| Upper::Un { op, dest, ft, fs };
        match code {
            0x10..=0x13 => return un(UnOp::Itof(code as u8 & 3)),
            0x14..=0x17 => return un(UnOp::Ftoi(code as u8 & 3)),
            0x1D => return un(UnOp::Abs),
            0x1F if dest == DEST_XYZ => return Upper::Clip { fs, ft },
            0x2F => return Upper::Nop,
            _ => {}
        }
    }
    Upper::Reserved(w & 0x07FF_FFFF)
}

/// Encodes an upper instruction (flag bits zero). `Reserved(w)` gives `w`.
/// Canonical NOP = `0x0000_02FF`.
pub fn encode_upper(u: &Upper) -> u32 {
    let regs = |dest: u8, ft: u8, fs: u8| {
        (dest as u32 & 15) << 21 | (ft as u32 & 31) << 16 | (fs as u32 & 31) << 11
    };
    // ACC/unary table: code c → bits 10..6 = c >> 2, funct = 0x3C | (c & 3).
    let special2 = |c: u32| ((c >> 2) << 6) | 0x3C | (c & 3);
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
            let code = arith_code(op, src).expect("arith form has a code");
            if acc {
                regs(dest, ft, fs) | special2(code)
            } else {
                regs(dest, ft, fs) | (fd as u32 & 31) << 6 | code
            }
        }
        Upper::Un { op, dest, ft, fs } => {
            let code = match op {
                UnOp::Itof(n) => 0x10 + (n as u32 & 3),
                UnOp::Ftoi(n) => 0x14 + (n as u32 & 3),
                UnOp::Abs => 0x1D,
            };
            regs(dest, ft, fs) | special2(code)
        }
        Upper::Clip { fs, ft } => regs(DEST_XYZ, ft, fs) | special2(0x1F),
        Upper::Nop => special2(0x2F),
        Upper::Reserved(w) => w,
    }
}

/// Sign-extends the 11-bit immediate of LQ/SQ/ILW/ISW (bits 10..0).
fn imm11(w: u32) -> i16 {
    ((w as i16) << 5) >> 5
}

/// Decodes a lower word (D60). Encodings from memory of public VU
/// descriptions, UNVERIFIED; the codes shared with macro mode (MOVE, MR32,
/// MTIR, MFIR, IADD, ISUB, IADDI, IAND, IOR) are cross-checked against the
/// EE decoder in tests.
pub fn decode_lower(w: u32) -> Lower {
    if w == LOWER_NOP {
        return Lower::Nop;
    }
    let dest = ((w >> 21) & 15) as u8;
    let (t, s, d) = (field(w, 16), field(w, 11), field(w, 6));
    let un = Lower::Unimplemented(w);
    match w >> 25 {
        0x40 => {
            let funct = w & 0x3F;
            let ialu = |op| Lower::Ialu {
                op,
                id: d & 15,
                is: s & 15,
                it: t & 15,
            };
            match funct {
                0x30 => ialu(Ialu::Add),
                0x31 => ialu(Ialu::Sub),
                0x34 => ialu(Ialu::And),
                0x35 => ialu(Ialu::Or),
                0x32 => Lower::Iaddi {
                    it: t & 15,
                    is: s & 15,
                    imm: ((d as i8) << 3) >> 3,
                },
                0x3C..=0x3F => match (((w >> 6) & 31) << 2) | (funct & 3) {
                    0x30 => Lower::Move { dest, ft: t, fs: s },
                    0x31 => Lower::Mr32 { dest, ft: t, fs: s },
                    0x34 | 0x36 => Lower::Lqx {
                        step: if w & 2 == 0 {
                            Step::PostInc
                        } else {
                            Step::PreDec
                        },
                        dest,
                        ft: t,
                        is: s & 15,
                    },
                    0x35 | 0x37 => Lower::Sqx {
                        step: if w & 2 == 0 {
                            Step::PostInc
                        } else {
                            Step::PreDec
                        },
                        dest,
                        fs: s,
                        it: t & 15,
                    },
                    0x3C => Lower::Mtir {
                        it: t & 15,
                        fs: s,
                        fsf: ((w >> 21) & 3) as u8,
                    },
                    0x3D => Lower::Mfir {
                        dest,
                        ft: t,
                        is: s & 15,
                    },
                    0x3E => Lower::Ilw {
                        dest,
                        it: t & 15,
                        is: s & 15,
                        imm: 0,
                    },
                    0x3F => Lower::Isw {
                        dest,
                        it: t & 15,
                        is: s & 15,
                        imm: 0,
                    },
                    _ => un,
                },
                _ => un,
            }
        }
        0x00 => Lower::Lq {
            dest,
            ft: t,
            is: s & 15,
            imm: imm11(w),
        },
        0x01 => Lower::Sq {
            dest,
            fs: s,
            it: t & 15,
            imm: imm11(w),
        },
        0x04 => Lower::Ilw {
            dest,
            it: t & 15,
            is: s & 15,
            imm: imm11(w),
        },
        0x05 => Lower::Isw {
            dest,
            it: t & 15,
            is: s & 15,
            imm: imm11(w),
        },
        op @ (0x08 | 0x09) => Lower::Iaddiu {
            it: t & 15,
            is: s & 15,
            imm: (((w >> 21) & 15) << 11 | (w & 0x7FF)) as u16,
            sub: op == 0x09,
        },
        _ => un,
    }
}
