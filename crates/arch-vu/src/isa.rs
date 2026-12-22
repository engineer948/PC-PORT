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

pub use pc_port_ir::ps2vu::{VuArith, VuDiv, VuSrc};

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

/// Condition of a PC-relative branch (D61). Signed 16-bit compares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cond {
    /// B / BAL.
    Always,
    /// IBEQ: vi[it] == vi[is].
    Eq,
    /// IBNE: vi[it] != vi[is].
    Ne,
    /// IBLTZ: vi[is] < 0.
    Ltz,
    /// IBGTZ: vi[is] > 0.
    Gtz,
    /// IBLEZ: vi[is] <= 0.
    Lez,
    /// IBGEZ: vi[is] >= 0.
    Gez,
}

/// Elementary-function unit operations that write P (D61).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Efu {
    /// x² + y² + z² of fs.
    Esadd,
    /// 1 / (x² + y² + z²).
    Ersadd,
    /// sqrt(x² + y² + z²).
    Eleng,
    /// 1 / sqrt(x² + y² + z²).
    Erleng,
    /// x + y + z + w.
    Esum,
    /// 1 / fs.fsf.
    Ercpr,
    /// sqrt(fs.fsf).
    Esqrt,
    /// 1 / sqrt(fs.fsf).
    Ersqrt,
    /// sin(fs.fsf), series valid for |x| <= pi/2 (D99).
    Esin,
    /// atan(fs.fsf) (D99).
    Eatan,
    /// exp(-fs.fsf) (D99).
    Eexp,
    /// atan(fs.y / fs.x) (D99).
    Eatanxy,
    /// atan(fs.z / fs.x) (D99).
    Eatanxz,
}

impl Efu {
    /// Whether the op reads one lane (`fsf`) instead of the vector.
    pub fn scalar(self) -> bool {
        matches!(
            self,
            Efu::Ercpr | Efu::Esqrt | Efu::Ersqrt | Efu::Esin | Efu::Eatan | Efu::Eexp
        )
    }
}

/// Random-number register operations (D61).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rop {
    /// Advance R, then ft.dest = R.
    Rnext,
    /// ft.dest = R.
    Rget,
    /// R = fs.fsf (23 bits).
    Rinit,
    /// R ^= fs.fsf (23 bits).
    Rxor,
}

/// Flag-register operations (D61). `imm` is 24 bits for clip ops, 12 bits
/// for status ops, unused for MAC ops (they use vi[is]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FlagOp {
    /// vi1 = (clip == imm24).
    Fceq,
    /// clip = imm24.
    Fcset,
    /// vi1 = (clip & imm24 != 0).
    Fcand,
    /// vi1 = ((clip | imm24) == 0xFFFFFF).
    Fcor,
    /// vi[it] = clip & 0xFFF.
    Fcget,
    /// vi[it] = (status == imm12).
    Fseq,
    /// status = (status & 0x3F) | (imm12 & 0xFC0).
    Fsset,
    /// vi[it] = status & imm12.
    Fsand,
    /// vi[it] = status | imm12.
    Fsor,
    /// vi[it] = (mac == vi[is]).
    Fmeq,
    /// vi[it] = mac & vi[is].
    Fmand,
    /// vi[it] = mac | vi[is].
    Fmor,
}

/// A decoded lower instruction (D60, D61). Field names follow the hardware
/// fields: `ft` bits 20..16, `fs` 15..11, `it` 20..16, `is` 15..11, `id`
/// 10..6.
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
    /// B/BAL/IBxx: if `cond` holds, jump to pc + 8 + off × 8 after the
    /// delay slot; `link` (BAL) writes vi[it] = return pair index.
    Branch {
        cond: Cond,
        it: u8,
        is: u8,
        off: i16,
        link: bool,
    },
    /// JR/JALR: jump to vi[is] × 8; `link` (JALR) writes vi[it].
    Jump {
        it: u8,
        is: u8,
        link: bool,
    },
    /// DIV/SQRT/RSQRT: Q = f(fs.fsf, ft.ftf), status D/I.
    Div {
        op: VuDiv,
        fs: u8,
        fsf: u8,
        ft: u8,
        ftf: u8,
    },
    WaitQ,
    /// EFU op: P = f(fs) (or f(fs.fsf) for scalar ops).
    Efu {
        op: Efu,
        fs: u8,
        fsf: u8,
    },
    /// ft.dest = P.
    Mfp {
        dest: u8,
        ft: u8,
    },
    WaitP,
    /// R ops: RNEXT/RGET use dest/ft, RINIT/RXOR use fs/fsf.
    R {
        op: Rop,
        dest: u8,
        ft: u8,
        fs: u8,
        fsf: u8,
    },
    Flag {
        op: FlagOp,
        it: u8,
        is: u8,
        imm: u32,
    },
    /// XTOP (`itop` false) / XITOP: vi[it] = TOP / ITOP.
    Xtop {
        it: u8,
        itop: bool,
    },
    /// XGKICK (special2 0x6C, VU1 only): kick the GIF packet at qword
    /// address vi[is] & 0x3FF of data memory to PATH1.
    Xgkick {
        is: u8,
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

/// `[acc][code]` → arithmetic form (see [`arith_table`]).
type ArithTable = [[Option<(VuArith, VuSrc)>; 128]; 2];

/// `(op, src)` of every arithmetic form by `[acc][6/7-bit code]`, built
/// once from [`arith_forms`] / [`arith_code`] (the first form with a code
/// wins, as in the linear search this table replaces).
fn arith_table() -> &'static ArithTable {
    use std::sync::OnceLock;
    static T: OnceLock<ArithTable> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [[None; 128]; 2];
        for (op, src, acc) in arith_forms() {
            if let Some(c) = arith_code(op, src) {
                let e = &mut t[acc as usize][c as usize & 0x7F];
                if e.is_none() {
                    *e = Some((op, src));
                }
            }
        }
        t
    })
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
    if let Some((op, src)) = arith_table()[acc as usize][code as usize & 0x7F] {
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
                    c @ 0x38..=0x3A => {
                        let op = [VuDiv::Div, VuDiv::Sqrt, VuDiv::Rsqrt][c as usize - 0x38];
                        // SQRT has no fs operand: canonical fs = fsf = 0.
                        let sq = op == VuDiv::Sqrt;
                        Lower::Div {
                            op,
                            fs: if sq { 0 } else { s },
                            fsf: if sq { 0 } else { ((w >> 21) & 3) as u8 },
                            ft: t,
                            ftf: ((w >> 23) & 3) as u8,
                        }
                    }
                    0x3B => Lower::WaitQ,
                    c @ 0x40..=0x43 => {
                        let op = [Rop::Rnext, Rop::Rget, Rop::Rinit, Rop::Rxor][c as usize - 0x40];
                        // Canonical: unused fields zero.
                        let writes = matches!(op, Rop::Rnext | Rop::Rget);
                        Lower::R {
                            op,
                            dest: if writes { dest } else { 0 },
                            ft: if writes { t } else { 0 },
                            fs: if writes { 0 } else { s },
                            fsf: if writes { 0 } else { ((w >> 21) & 3) as u8 },
                        }
                    }
                    0x64 => Lower::Mfp { dest, ft: t },
                    c @ (0x68 | 0x69) => Lower::Xtop {
                        it: t & 15,
                        itop: c == 0x69,
                    },
                    0x6C => Lower::Xgkick { is: s },
                    c @ (0x70..=0x76 | 0x78..=0x7A | 0x7C..=0x7E) => {
                        let op = match c {
                            0x70 => Efu::Esadd,
                            0x71 => Efu::Ersadd,
                            0x72 => Efu::Eleng,
                            0x73 => Efu::Erleng,
                            0x74 => Efu::Eatanxy,
                            0x75 => Efu::Eatanxz,
                            0x76 => Efu::Esum,
                            0x78 => Efu::Esqrt,
                            0x79 => Efu::Ersqrt,
                            0x7A => Efu::Ercpr,
                            0x7C => Efu::Esin,
                            0x7D => Efu::Eatan,
                            _ => Efu::Eexp,
                        };
                        Lower::Efu {
                            op,
                            fs: s,
                            fsf: if op.scalar() {
                                ((w >> 21) & 3) as u8
                            } else {
                                0
                            },
                        }
                    }
                    0x7B => Lower::WaitP,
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
        op @ (0x10..=0x18 | 0x1A..=0x1C) => {
            let imm24 = w & 0xFF_FFFF;
            let imm12 = ((w >> 21) & 1) << 11 | (w & 0x7FF);
            let (op, imm) = match op {
                0x10 => (FlagOp::Fceq, imm24),
                0x11 => (FlagOp::Fcset, imm24),
                0x12 => (FlagOp::Fcand, imm24),
                0x13 => (FlagOp::Fcor, imm24),
                0x14 => (FlagOp::Fseq, imm12),
                0x15 => (FlagOp::Fsset, imm12),
                0x16 => (FlagOp::Fsand, imm12),
                0x17 => (FlagOp::Fsor, imm12),
                0x18 => (FlagOp::Fmeq, 0),
                0x1A => (FlagOp::Fmand, 0),
                0x1B => (FlagOp::Fmor, 0),
                _ => (FlagOp::Fcget, 0),
            };
            // Clip ops other than FCGET and FSSET have no register fields;
            // canonical it/is = 0 there.
            let clip24 = matches!(
                op,
                FlagOp::Fceq | FlagOp::Fcset | FlagOp::Fcand | FlagOp::Fcor
            );
            let mac = matches!(op, FlagOp::Fmeq | FlagOp::Fmand | FlagOp::Fmor);
            Lower::Flag {
                op,
                it: if clip24 || op == FlagOp::Fsset {
                    0
                } else {
                    t & 15
                },
                is: if mac { s & 15 } else { 0 },
                imm,
            }
        }
        op @ (0x20 | 0x21 | 0x28 | 0x29 | 0x2C..=0x2F) => {
            let cond = match op {
                0x20 | 0x21 => Cond::Always,
                0x28 => Cond::Eq,
                0x29 => Cond::Ne,
                0x2C => Cond::Ltz,
                0x2D => Cond::Gtz,
                0x2E => Cond::Lez,
                _ => Cond::Gez,
            };
            let uses_it = matches!(cond, Cond::Eq | Cond::Ne) || op == 0x21;
            let uses_is = cond != Cond::Always;
            Lower::Branch {
                cond,
                it: if uses_it { t & 15 } else { 0 },
                is: if uses_is { s & 15 } else { 0 },
                off: imm11(w),
                link: op == 0x21,
            }
        }
        0x24 => Lower::Jump {
            it: 0,
            is: s & 15,
            link: false,
        },
        0x25 => Lower::Jump {
            it: t & 15,
            is: s & 15,
            link: true,
        },
        _ => un,
    }
}
