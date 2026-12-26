// SPDX-License-Identifier: GPL-3.0-or-later
//! Pre-decoded pairs with specialised handlers (D105).
//!
//! Every pair of micro memory decodes once into a [`Dec`]: the decoded
//! upper/lower operations, their pipeline footprint ([`Timing`]) and one
//! handler function per half, picked at decode for the exact operation form
//! (op, operand source, ACC or fd), so executing a pair does no operation
//! dispatch beyond two indirect calls. The cache validates the raw words of
//! a pair on every fetch, so MPG, EE stores and DMA into micro memory need
//! no invalidation.
//!
//! Handlers write the state directly, one half after the other. That equals
//! the D59 order ("both halves read the pre-pair state, the lower result is
//! written first, the upper result last") when the second half reads
//! nothing the first one writes (and, if the lower half runs second, writes
//! nothing the upper one writes). [`order`] picks lower-first, upper-first
//! or, for the few pairs where neither works, the general path
//! (`Vu::upper` computes an effect, `Vu::lower` runs, the effect is
//! applied). Data-dependent branches are avoided in the per-lane loops:
//! on real microprograms mispredictions cost more than the work skipped.

use super::{lane_flags, Timing, Vu, VuKind};
use crate::isa::{self, Cond, FlagOp, Lower, UnOp, Upper, VuSrc};
use pc_port_ir::ps2float as pf;
use pc_port_ir::ps2vu::{self as vu, VuArith};

/// Upper-half handler.
pub(super) type UpFn = fn(&mut Vu, &Dec);
/// Lower-half handler: returns the target of a taken branch / jump.
pub(super) type LoFn = fn(&mut Vu, &Dec, u32) -> Option<u32>;

/// How a pair executes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Run,
    /// Reserved upper word: stop.
    Reserved,
    /// Unimplemented lower word (this value): stop.
    Unimplemented(u32),
}

/// One decoded pair.
#[derive(Clone, Copy)]
pub(super) struct Dec {
    /// The raw pair it was decoded from: lower word | upper word << 32.
    pub raw: u64,
    pub kind: Kind,
    /// Order of the halves' handlers.
    pub order: Order,
    pub upper: Upper,
    /// `None` = NOP or I bit.
    pub lower: Option<Lower>,
    pub t: Timing,
    pub up: UpFn,
    pub lo: LoFn,
}

impl Dec {
    /// Decodes the raw pair `raw` (lower | upper << 32) exactly as the
    /// reference `step` does.
    pub fn decode(kind: VuKind, raw: u64) -> Dec {
        let (lw, uw) = (raw as u32, (raw >> 32) as u32);
        let mut d = Dec {
            raw,
            kind: Kind::Run,
            order: Order::UpperFirst,
            upper: Upper::Nop,
            lower: None,
            t: Timing::default(),
            up: up_nop,
            lo: lo_none,
        };
        let upper = isa::decode_upper(uw);
        if let Upper::Reserved(_) = upper {
            d.kind = Kind::Reserved;
            return d;
        }
        let lower = if uw & isa::BIT_I != 0 {
            None
        } else {
            match isa::decode_lower(lw) {
                Lower::Nop => None,
                Lower::Unimplemented(w) => {
                    d.kind = Kind::Unimplemented(w);
                    return d;
                }
                Lower::Xgkick { .. } if kind != VuKind::Vu1 => {
                    d.kind = Kind::Unimplemented(lw);
                    return d;
                }
                l => Some(l),
            }
        };
        d.upper = upper;
        d.lower = lower;
        d.t = Timing::of(&upper, lower.as_ref());
        let (order, div_drops_status) = order(&upper, lower.as_ref());
        d.order = order;
        d.up = up_fn(&upper);
        d.lo = match lower {
            Some(Lower::Div { .. }) if div_drops_status => lo_div_keep_status,
            _ => lo_fn(lower.as_ref()),
        };
        d
    }
}

/// vf register set: bit n = vfn (vf0 is never in a set: reads give the
/// constant, writes are dropped).
fn vf_bit(r: u8) -> u32 {
    (1u32 << (r & 31)) & !1
}

/// What one half of a pair reads and writes, besides vi registers, data
/// memory, P, R and the GIF output (which only the lower half touches) and
/// ACC, I and Q (which no lower op writes; Q changes at issue, I after both
/// halves).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Footprint {
    pub vf_r: u32,
    /// vf registers written. A write merges `dest` lanes into the old value,
    /// so every written register is in `vf_r` too.
    pub vf_w: u32,
    pub status_r: bool,
    pub status_w: bool,
    pub mac_r: bool,
    pub mac_w: bool,
    /// The clip flag and its pipeline (`clip_q`, `clip_vis`).
    pub clip_r: bool,
    pub clip_w: bool,
}

pub(super) fn upper_footprint(u: &Upper) -> Footprint {
    let mut f = Footprint::default();
    match *u {
        Upper::Arith {
            op,
            acc,
            fd,
            fs,
            ft,
            ..
        } => {
            f.vf_r = vf_bit(fs) | vf_bit(ft);
            if !acc {
                f.vf_r |= vf_bit(fd);
                f.vf_w = vf_bit(fd);
            }
            // status_fmac keeps the old I/D and sticky bits.
            f.status_r = op.sets_flags();
            f.status_w = op.sets_flags();
            f.mac_w = op.sets_flags();
        }
        Upper::Un { ft, fs, .. } => {
            f.vf_r = vf_bit(fs) | vf_bit(ft);
            f.vf_w = vf_bit(ft);
        }
        Upper::Clip { fs, ft } => {
            f.vf_r = vf_bit(fs) | vf_bit(ft);
            // clip_update shifts the old judgements; clip_write queues.
            f.clip_r = true;
            f.clip_w = true;
        }
        Upper::Nop | Upper::Reserved(_) => {}
    }
    f
}

pub(super) fn lower_footprint(l: &Lower) -> Footprint {
    let mut f = Footprint::default();
    match *l {
        Lower::Move { ft, fs, .. } | Lower::Mr32 { ft, fs, .. } => {
            f.vf_r = vf_bit(ft) | vf_bit(fs);
            f.vf_w = vf_bit(ft);
        }
        Lower::Mtir { fs, .. } => f.vf_r = vf_bit(fs),
        Lower::Mfir { ft, .. }
        | Lower::Lq { ft, .. }
        | Lower::Lqx { ft, .. }
        | Lower::Mfp { ft, .. } => {
            f.vf_r = vf_bit(ft);
            f.vf_w = vf_bit(ft);
        }
        Lower::Sq { fs, .. } | Lower::Sqx { fs, .. } => f.vf_r = vf_bit(fs),
        Lower::Div { fs, ft, .. } => {
            f.vf_r = vf_bit(fs) | vf_bit(ft);
            // status_div keeps the other bits.
            f.status_r = true;
            f.status_w = true;
        }
        Lower::Efu { fs, .. } => f.vf_r = vf_bit(fs),
        Lower::R { op, ft, fs, .. } => match op {
            isa::Rop::Rinit | isa::Rop::Rxor => f.vf_r = vf_bit(fs),
            isa::Rop::Rget | isa::Rop::Rnext => {
                f.vf_r = vf_bit(ft);
                f.vf_w = vf_bit(ft);
            }
        },
        Lower::Flag { op, .. } => match op {
            FlagOp::Fcset => f.clip_w = true,
            FlagOp::Fsset => {
                f.status_r = true;
                f.status_w = true;
            }
            FlagOp::Fceq | FlagOp::Fcand | FlagOp::Fcor | FlagOp::Fcget => f.clip_r = true,
            FlagOp::Fseq | FlagOp::Fsand | FlagOp::Fsor => f.status_r = true,
            FlagOp::Fmeq | FlagOp::Fmand | FlagOp::Fmor => f.mac_r = true,
        },
        Lower::Nop
        | Lower::Unimplemented(_)
        | Lower::Ialu { .. }
        | Lower::Iaddi { .. }
        | Lower::Iaddiu { .. }
        | Lower::Ilw { .. }
        | Lower::Isw { .. }
        | Lower::Branch { .. }
        | Lower::Jump { .. }
        | Lower::WaitQ
        | Lower::WaitP
        | Lower::Xgkick { .. }
        | Lower::Xtop { .. } => {}
    }
    f
}

/// Whether half `a` running completely before half `b`, each writing the
/// state directly, leaves the D59 result (both halves read the pre-pair
/// state; on a common target the upper write survives): `b` must not read
/// anything `a` writes, and unless `b` is the upper half it must not write
/// anything `a` writes either.
pub(super) fn first_then(a: &Footprint, b: &Footprint, b_is_upper: bool) -> bool {
    let reads_ok = a.vf_w & b.vf_r == 0
        && !(a.status_w && b.status_r)
        && !(a.mac_w && b.mac_r)
        && !(a.clip_w && b.clip_r);
    let writes_ok = b_is_upper
        || (a.vf_w & b.vf_w == 0
            && !(a.status_w && b.status_w)
            && !(a.mac_w && b.mac_w)
            && !(a.clip_w && b.clip_w));
    reads_ok && writes_ok
}

/// Execution order of a pair's halves (see the module comment).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Order {
    /// Upper handler, then lower handler.
    UpperFirst,
    /// Lower handler, then upper handler.
    LowerFirst,
    /// The general effect path.
    General,
}

/// The order a pair can run in, and whether its DIV must leave status alone
/// (an FMAC in the same pair writes status from the pre-pair value, so
/// DIV's D/I bits never survive the pair).
pub(super) fn order(u: &Upper, l: Option<&Lower>) -> (Order, bool) {
    let Some(l) = l else {
        return (Order::UpperFirst, false);
    };
    let (fu, mut fl) = (upper_footprint(u), lower_footprint(l));
    if first_then(&fl, &fu, true) {
        return (Order::LowerFirst, false);
    }
    if first_then(&fu, &fl, false) {
        return (Order::UpperFirst, false);
    }
    if matches!(l, Lower::Div { .. }) && fu.status_w {
        fl.status_r = false;
        fl.status_w = false;
        if first_then(&fu, &fl, false) {
            return (Order::UpperFirst, true);
        }
    }
    (Order::General, false)
}

/// The handler of upper operation `u`.
fn up_fn(u: &Upper) -> UpFn {
    match *u {
        Upper::Arith { op, src, acc, .. } => {
            let s = match src {
                VuSrc::Vec => 0,
                VuSrc::Bc(_) => 1,
                VuSrc::I => 2,
                VuSrc::Q => 3,
            };
            macro_rules! forms {
                ($o:literal) => {
                    match (s, acc) {
                        (0, false) => up_fmac::<$o, 0, false>,
                        (1, false) => up_fmac::<$o, 1, false>,
                        (2, false) => up_fmac::<$o, 2, false>,
                        (3, false) => up_fmac::<$o, 3, false>,
                        (0, true) => up_fmac::<$o, 0, true>,
                        (1, true) => up_fmac::<$o, 1, true>,
                        (2, true) => up_fmac::<$o, 2, true>,
                        _ => up_fmac::<$o, 3, true>,
                    }
                };
            }
            match op {
                VuArith::Add => forms!(0),
                VuArith::Sub => forms!(1),
                VuArith::Mul => forms!(2),
                VuArith::Madd => forms!(3),
                VuArith::Msub => forms!(4),
                VuArith::Max => forms!(5),
                VuArith::Min => forms!(6),
                VuArith::Op => up_generic,
            }
        }
        Upper::Un { .. } => up_un,
        Upper::Clip { .. } => up_clip,
        Upper::Nop | Upper::Reserved(_) => up_nop,
    }
}

/// `VuArith` of the `up_fmac` const parameter.
pub(super) const fn arith_of(o: u8) -> VuArith {
    match o {
        0 => VuArith::Add,
        1 => VuArith::Sub,
        2 => VuArith::Mul,
        3 => VuArith::Madd,
        4 => VuArith::Msub,
        5 => VuArith::Max,
        _ => VuArith::Min,
    }
}

fn up_nop(_: &mut Vu, _: &Dec) {}

/// Any upper op through the general effect path.
pub(super) fn up_generic(v: &mut Vu, d: &Dec) {
    let e = v.upper(d.upper);
    v.apply(e);
}

/// ADD/SUB/MUL/MADD/MSUB/MAX/MINI and their ACC forms: operation `O`
/// (see [`arith_of`]), operand `S` (0 vector, 1 broadcast, 2 I, 3 Q).
/// Same values as `Vu::upper` + `Vu::apply`.
pub(super) fn up_fmac<const O: u8, const S: u8, const ACC: bool>(v: &mut Vu, d: &Dec) {
    let Upper::Arith {
        src,
        dest,
        fd,
        fs,
        ft,
        ..
    } = d.upper
    else {
        return;
    };
    let op = arith_of(O);
    let (s, tv) = (v.vf(fs), v.vf(ft));
    let bc = match src {
        VuSrc::Bc(b) => b as usize & 3,
        _ => 0,
    };
    let mut r = if ACC { v.acc } else { v.vf(fd) };
    // MAC flag nibbles (D54): zero, sign, underflow, overflow; lane x is
    // bit 3 of each nibble. Same bits as `mac_lane` + `status_fmac`.
    let (mut z, mut sg, mut u, mut o) = (0u32, 0u32, 0u32, 0u32);
    for (l, x) in r.iter_mut().enumerate() {
        let t = match S {
            0 => tv[l],
            1 => tv[bc],
            2 => v.i,
            _ => v.q,
        };
        let (y, ou) = lane_flags(op, ACC, s[l], t, v.acc[l]);
        let b = 3 - l as u32;
        let on = (dest as u32 >> b) & 1;
        *x = if on != 0 { y } else { *x };
        z |= ((((y >> 23) & 0xFF == 0) as u32) & on) << b;
        sg |= ((y >> 31) & on) << b;
        u |= ((ou & pf::FLAG_U) & on) << b;
        o |= (((ou & pf::FLAG_O) >> 1) & on) << b;
    }
    if op.sets_flags() {
        v.mac = z | sg << 4 | u << 8 | o << 12;
        let n = (z != 0) as u32
            | ((sg != 0) as u32) << 1
            | ((u != 0) as u32) << 2
            | ((o != 0) as u32) << 3;
        v.status = (v.status & 0xFF0) | n | (n << 6);
    }
    if ACC {
        v.acc = r;
    } else {
        v.set_vf(fd, r);
    }
}

/// ABS / ITOFn / FTOIn: only the `dest` lanes are converted.
pub(super) fn up_un(v: &mut Vu, d: &Dec) {
    let Upper::Un { op, dest, ft, fs } = d.upper else {
        return;
    };
    let s = v.vf(fs);
    let mut r = v.vf(ft);
    // Every lane is converted and the `dest` lanes selected: no
    // data-dependent branch per lane (D105).
    for (l, x) in r.iter_mut().enumerate() {
        let y = match op {
            UnOp::Abs => s[l] & 0x7FFF_FFFF,
            UnOp::Itof(n) => vu::itof(s[l], vu::FIX_SHIFTS[n as usize & 3]),
            UnOp::Ftoi(n) => vu::ftoi(s[l], vu::FIX_SHIFTS[n as usize & 3]),
        };
        *x = if dest & vu::lane_bit(l) != 0 { y } else { *x };
    }
    v.set_vf(ft, r);
}

/// CLIPw.xyz.
pub(super) fn up_clip(v: &mut Vu, d: &Dec) {
    let Upper::Clip { fs, ft } = d.upper else {
        return;
    };
    let bits = vu::clip_bits(v.vf(fs), v.vf(ft)[3]);
    let c = vu::clip_update(v.clip, bits);
    v.clip_write(c);
}

// Specialised lower handlers: each is the matching arm of `Vu::lower`
// (same reads, same writes, same order), without the dispatch over every
// lower operation. The differential tests compare them with the reference
// interpreter.

/// The handler of lower operation `l` (`None` = NOP or I bit).
fn lo_fn(l: Option<&Lower>) -> LoFn {
    match l {
        None => lo_none,
        Some(Lower::Lq { .. }) => lo_lq,
        Some(Lower::Sq { .. }) => lo_sq,
        Some(Lower::Lqx { .. }) => lo_lqx,
        Some(Lower::Sqx { .. }) => lo_sqx,
        Some(Lower::Iaddiu { .. }) => lo_iaddiu,
        Some(Lower::Iaddi { .. }) => lo_iaddi,
        Some(Lower::Isw { .. }) => lo_isw,
        Some(Lower::Branch { .. }) => lo_branch,
        Some(_) => lo_generic,
    }
}

/// The qword index `vi[n] + imm` of LQ/SQ/ILW/ISW.
#[inline(always)]
fn ix(v: &Vu, n: u8, imm: i16) -> u32 {
    (v.vi(n) as u32).wrapping_add(imm as i32 as u32)
}

pub(super) fn lo_lq(v: &mut Vu, d: &Dec, _: u32) -> Option<u32> {
    if let Some(Lower::Lq { dest, ft, is, imm }) = d.lower {
        let x = v.load_q(ix(v, is, imm));
        let r = vu::merge(v.vf(ft), x, dest);
        v.set_vf(ft, r);
    }
    None
}

pub(super) fn lo_sq(v: &mut Vu, d: &Dec, _: u32) -> Option<u32> {
    if let Some(Lower::Sq { dest, fs, it, imm }) = d.lower {
        let at = ix(v, it, imm);
        v.store_q(at, v.vf(fs), dest);
    }
    None
}

pub(super) fn lo_lqx(v: &mut Vu, d: &Dec, _: u32) -> Option<u32> {
    if let Some(Lower::Lqx { step, dest, ft, is }) = d.lower {
        let n = v.step_vi(step, is);
        let x = v.load_q(n);
        let r = vu::merge(v.vf(ft), x, dest);
        v.set_vf(ft, r);
    }
    None
}

pub(super) fn lo_sqx(v: &mut Vu, d: &Dec, _: u32) -> Option<u32> {
    if let Some(Lower::Sqx { step, dest, fs, it }) = d.lower {
        let n = v.step_vi(step, it);
        v.store_q(n, v.vf(fs), dest);
    }
    None
}

pub(super) fn lo_iaddiu(v: &mut Vu, d: &Dec, _: u32) -> Option<u32> {
    if let Some(Lower::Iaddiu { it, is, imm, sub }) = d.lower {
        let a = v.vi(is);
        let r = if sub {
            a.wrapping_sub(imm)
        } else {
            a.wrapping_add(imm)
        };
        v.set_vi(it, r);
    }
    None
}

pub(super) fn lo_iaddi(v: &mut Vu, d: &Dec, _: u32) -> Option<u32> {
    if let Some(Lower::Iaddi { it, is, imm }) = d.lower {
        let r = v.vi(is).wrapping_add(imm as i16 as u16);
        v.set_vi(it, r);
    }
    None
}

pub(super) fn lo_isw(v: &mut Vu, d: &Dec, _: u32) -> Option<u32> {
    if let Some(Lower::Isw { dest, it, is, imm }) = d.lower {
        let x = v.vi(it) as u32;
        let at = ix(v, is, imm);
        v.store_q(at, [x; 4], dest);
    }
    None
}

pub(super) fn lo_branch(v: &mut Vu, d: &Dec, pc: u32) -> Option<u32> {
    let Some(Lower::Branch {
        cond,
        it,
        is,
        off,
        link,
    }) = d.lower
    else {
        return None;
    };
    let mask = v.micro.len() as u32 - 1;
    let (a, b) = (v.vi(is) as i16, v.vi(it) as i16);
    let taken = match cond {
        Cond::Always => true,
        Cond::Eq => a == b,
        Cond::Ne => a != b,
        Cond::Ltz => a < 0,
        Cond::Gtz => a > 0,
        Cond::Lez => a <= 0,
        Cond::Gez => a >= 0,
    };
    if link {
        // Return pair index after the delay slot (BAL).
        v.set_vi(it, ((pc.wrapping_add(16) & mask) / 8) as u16);
    }
    let t = pc.wrapping_add(8).wrapping_add((off as i32 * 8) as u32) & mask;
    taken.then_some(t)
}

fn lo_none(_: &mut Vu, _: &Dec, _: u32) -> Option<u32> {
    None
}

/// DIV/SQRT/RSQRT whose status write an FMAC of the same pair overwrites
/// (see [`order`]): only the FDIV result is started.
pub(super) fn lo_div_keep_status(v: &mut Vu, d: &Dec, pc: u32) -> Option<u32> {
    let status = v.status;
    let t = lo_generic(v, d, pc);
    v.status = status;
    t
}

/// Any lower op through the general interpreter.
pub(super) fn lo_generic(v: &mut Vu, d: &Dec, pc: u32) -> Option<u32> {
    match d.lower {
        Some(l) => v.lower(l, pc),
        None => None,
    }
}
