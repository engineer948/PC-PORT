// SPDX-License-Identifier: GPL-3.0-or-later
//! Frozen copy of the VU interpreter's execution path as it was before the
//! decode cache / fused-flag speed-up (test oracle, like the D78 raster
//! reference). [`Vu::run_reference`] / [`Vu::step_reference`] must leave
//! exactly the same state as [`Vu::run`] / [`Vu::step`]; the differential
//! tests (`tests/fast_vs_reference.rs`, runtime-ps2 `tests/vsync_bench.rs`)
//! check it. Do not optimise this file.

use super::{rnext, Effect, Stop, Vu, VuKind, ONE};
use crate::isa::{
    self, arith, arith_code, arith_forms, Cond, Efu, FlagOp, Lower, Rop, UnOp, Upper, VuArith,
    VuDiv, VuSrc, DEST_XYZ,
};
use pc_port_ir::ps2float as pf;
use pc_port_ir::ps2vu::{self as vu, Vec4};

/// Reference copy of the D95 pipeline timing (kept separate from the fast
/// interpreter's constants on purpose: the differential test compares the
/// two). Cycles until Q holds a DIV/SQRT/RSQRT result, and until a vf
/// written by an FMAC or lower float op can be read without a stall.
const REF_DIV_CYCLES: u64 = 7;
const REF_SQRT_CYCLES: u64 = 7;
const REF_RSQRT_CYCLES: u64 = 13;
const REF_VF_WRITE_CYCLES: u64 = 4;

/// The vf (register, lane) pairs a pair reads (vf0 included; it never
/// stalls because nothing records a write to it).
fn vf_reads_ref(u: &Upper, l: Option<&Lower>) -> Vec<(u8, usize)> {
    let mut out = Vec::new();
    let lanes = |m: u8| (0..4).filter(move |&k| m & vu::lane_bit(k) != 0);
    match *u {
        Upper::Arith {
            op,
            src,
            dest,
            fs,
            ft,
            ..
        } => {
            for k in lanes(dest) {
                if op == VuArith::Op {
                    out.push((fs, vu::OUTER_FS[k]));
                    out.push((ft, vu::OUTER_FT[k]));
                } else {
                    out.push((fs, k));
                    match src {
                        VuSrc::Vec => out.push((ft, k)),
                        VuSrc::Bc(b) => out.push((ft, b as usize & 3)),
                        VuSrc::I | VuSrc::Q => {}
                    }
                }
            }
        }
        Upper::Un { dest, fs, .. } => out.extend(lanes(dest).map(|k| (fs, k))),
        Upper::Clip { fs, ft } => {
            out.extend([(fs, 0), (fs, 1), (fs, 2), (ft, 3)]);
        }
        Upper::Nop | Upper::Reserved(_) => {}
    }
    match l {
        Some(&Lower::Move { dest, fs, .. })
        | Some(&Lower::Sq { dest, fs, .. })
        | Some(&Lower::Sqx { dest, fs, .. }) => out.extend(lanes(dest).map(|k| (fs, k))),
        Some(&Lower::Mr32 { dest, fs, .. }) => out.extend(lanes(dest).map(|k| (fs, (k + 1) % 4))),
        Some(&Lower::Mtir { fs, fsf, .. }) => out.push((fs, fsf as usize & 3)),
        Some(&Lower::Div {
            op,
            fs,
            fsf,
            ft,
            ftf,
        }) => {
            if op != VuDiv::Sqrt {
                out.push((fs, fsf as usize & 3));
            }
            out.push((ft, ftf as usize & 3));
        }
        Some(&Lower::Efu { op, fs, fsf }) => match op {
            Efu::Esum => out.extend((0..4).map(|k| (fs, k))),
            Efu::Ercpr | Efu::Esqrt | Efu::Ersqrt => out.push((fs, fsf as usize & 3)),
            _ => out.extend((0..3).map(|k| (fs, k))),
        },
        Some(&Lower::R {
            op: Rop::Rinit | Rop::Rxor,
            fs,
            fsf,
            ..
        }) => out.push((fs, fsf as usize & 3)),
        _ => {}
    }
    out
}

/// The vf (register, lane) pairs a pair writes.
fn vf_writes_ref(u: &Upper, l: Option<&Lower>) -> Vec<(u8, usize)> {
    let mut out = Vec::new();
    let lanes = |m: u8| (0..4).filter(move |&k| m & vu::lane_bit(k) != 0);
    match *u {
        Upper::Arith {
            acc: false,
            dest,
            fd,
            ..
        } => out.extend(lanes(dest).map(|k| (fd, k))),
        Upper::Un { dest, ft, .. } => out.extend(lanes(dest).map(|k| (ft, k))),
        _ => {}
    }
    match l {
        Some(&Lower::Move { dest, ft, .. })
        | Some(&Lower::Mr32 { dest, ft, .. })
        | Some(&Lower::Mfir { dest, ft, .. })
        | Some(&Lower::Lq { dest, ft, .. })
        | Some(&Lower::Lqx { dest, ft, .. })
        | Some(&Lower::Mfp { dest, ft })
        | Some(&Lower::R {
            op: Rop::Rget | Rop::Rnext,
            dest,
            ft,
            ..
        }) => out.extend(lanes(dest).map(|k| (ft, k))),
        _ => {}
    }
    out
}

/// The pre-speed-up upper decoder (linear search over every form).
pub fn decode_upper_ref(w: u32) -> Upper {
    let funct = w & 0x3F;
    let dest = ((w >> 21) & 15) as u8;
    let field = |sh: u32| ((w >> sh) & 31) as u8;
    let (fd, fs, ft) = (field(6), field(11), field(16));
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

impl Vu {
    /// Runs at most `max_steps` pairs. Stops early at the end of the
    /// microprogram or on an unimplemented/reserved instruction (the unit
    /// stays at that pc, `running` stays true).
    #[doc(hidden)]
    pub fn run_reference(&mut self, max_steps: u64) -> Stop {
        for _ in 0..max_steps {
            match self.step_reference() {
                Ok(true) => {}
                Ok(false) => return Stop::Ended,
                Err(stop) => return stop,
            }
        }
        Stop::StepLimit
    }

    /// Executes one pair. `Ok(true)` = continue, `Ok(false)` = the
    /// microprogram ended with this pair. On `Err` nothing was changed.
    ///
    /// Order (D59): both halves read the state as it was before the pair;
    /// the lower result is written first, then the upper result, so the
    /// upper wins when both write the same register. With the I bit the
    /// lower word is an immediate written to I *after* the upper op read
    /// the old I (UNVERIFIED).
    #[doc(hidden)]
    pub fn step_reference(&mut self) -> Result<bool, Stop> {
        let pc = self.pc;
        let (lw, uw) = self.fetch(pc);
        let upper = decode_upper_ref(uw);
        if let Upper::Reserved(_) = upper {
            return Err(Stop::Reserved { pc, upper: uw });
        }
        let lower: Option<Lower> = if uw & isa::BIT_I != 0 {
            None
        } else {
            match isa::decode_lower(lw) {
                Lower::Nop => None,
                Lower::Unimplemented(w) => return Err(Stop::Unimplemented { pc, lower: w }),
                Lower::Xgkick { .. } if self.kind != VuKind::Vu1 => {
                    return Err(Stop::Unimplemented { pc, lower: lw })
                }
                l => Some(l),
            }
        };
        // D95 stalls: wait for every vf lane read; WAITQ and a new FDIV op
        // wait for the pending Q result.
        let mut issue = self.cycle;
        for (r, k) in vf_reads_ref(&upper, lower.as_ref()) {
            if r != 0 {
                issue = issue.max(self.vf_ready[r as usize][k]);
            }
        }
        let fdiv_wait = matches!(lower, Some(Lower::WaitQ | Lower::Div { .. }));
        if let (true, Some((ready, _))) = (fdiv_wait, self.q_pending) {
            issue = issue.max(ready);
        }
        self.cycle = issue;
        if let Some((ready, v)) = self.q_pending {
            if ready <= self.cycle {
                self.q = v;
                self.q_pending = None;
            }
        }
        self.clip_tick();
        let effect = self.upper_ref(upper);
        // The lower op runs before `effect` is applied, so it sees the
        // pre-pair registers and the upper result wins on the same vf.
        let target = match lower {
            Some(l) => self.lower_ref(l, pc),
            None => None,
        };
        self.apply_ref(effect);
        for (r, k) in vf_writes_ref(&upper, lower.as_ref()) {
            if r != 0 {
                self.vf_ready[r as usize][k] = self.cycle + REF_VF_WRITE_CYCLES;
            }
        }
        self.cycle += 1;
        if uw & isa::BIT_I != 0 {
            self.i = lw;
        }
        // MIPS-style delay slot (D61): the pair at `npc` always runs next;
        // a taken branch decides the pair after it.
        self.pc = self.npc;
        self.npc = target.unwrap_or_else(|| self.next_pc(self.npc));
        if self.end_pending {
            self.end_pending = false;
            self.running = false;
            if let Some((_, v)) = self.q_pending.take() {
                self.q = v;
            }
            return Ok(false);
        }
        if uw & isa::BIT_E != 0 {
            self.end_pending = true;
        }
        Ok(true)
    }

    /// Computes an upper operation from the current state without writing.
    fn upper_ref(&self, u: Upper) -> Effect {
        match u {
            Upper::Arith {
                op,
                src,
                acc,
                dest,
                fd,
                fs,
                ft,
            } => {
                let (r, mac) = vu::compute_flags(
                    op,
                    src,
                    acc,
                    dest,
                    self.vf(fs),
                    self.vf(ft),
                    self.acc,
                    self.i,
                    self.q,
                );
                let flags = op
                    .sets_flags()
                    .then(|| (mac, vu::status_fmac(self.status, mac)));
                if acc {
                    Effect {
                        acc: Some(vu::merge(self.acc, r, dest)),
                        flags,
                        ..Effect::default()
                    }
                } else {
                    Effect {
                        vf: Some((fd, vu::merge(self.vf(fd), r, dest))),
                        flags,
                        ..Effect::default()
                    }
                }
            }
            Upper::Un { op, dest, ft, fs } => {
                let s = self.vf(fs);
                let r = match op {
                    UnOp::Abs => s.map(|x| x & 0x7FFF_FFFF),
                    UnOp::Itof(n) => s.map(|x| vu::itof(x, vu::FIX_SHIFTS[n as usize & 3])),
                    UnOp::Ftoi(n) => s.map(|x| vu::ftoi(x, vu::FIX_SHIFTS[n as usize & 3])),
                };
                Effect {
                    vf: Some((ft, vu::merge(self.vf(ft), r, dest))),
                    ..Effect::default()
                }
            }
            Upper::Clip { fs, ft } => {
                let bits = vu::clip_bits(self.vf(fs), self.vf(ft)[3]);
                Effect {
                    clip: Some(vu::clip_update(self.clip, bits)),
                    ..Effect::default()
                }
            }
            Upper::Nop | Upper::Reserved(_) => Effect::default(),
        }
    }

    /// Byte address in data memory of qword `index` (wraps).
    fn qaddr_ref(&self, index: u32) -> u32 {
        index.wrapping_mul(16) & (self.data.len() as u32 - 1)
    }

    fn load_q_ref(&self, index: u32) -> Vec4 {
        let a = self.qaddr_ref(index);
        std::array::from_fn(|l| self.data_read(a + 4 * l as u32, 4) as u32)
    }

    /// Stores the lanes of `v` selected by `dest` at qword `index`.
    fn store_q_ref(&mut self, index: u32, v: Vec4, dest: u8) {
        let a = self.qaddr_ref(index);
        for (l, &x) in v.iter().enumerate() {
            if dest & vu::lane_bit(l) != 0 {
                self.data_write(a + 4 * l as u32, 4, x as u128);
            }
        }
    }

    /// Executes a lower operation (D60, D61) of the pair at `pc` directly on
    /// the state. Returns the target byte address of a taken branch.
    fn lower_ref(&mut self, l: Lower, pc: u32) -> Option<u32> {
        let mask = self.micro.len() as u32 - 1;
        // Return pair index after the delay slot (BAL/JALR link).
        let link = (pc.wrapping_add(16) & mask) / 8;
        let vi = |v: &Self, n: u8| v.vi(n) as u32;
        let ix = |v: &Self, n: u8, imm: i16| vi(v, n).wrapping_add(imm as i32 as u32);
        match l {
            Lower::Nop | Lower::Unimplemented(_) => {}
            Lower::Move { dest, ft, fs } => {
                let r = vu::merge(self.vf(ft), self.vf(fs), dest);
                self.set_vf(ft, r);
            }
            Lower::Mr32 { dest, ft, fs } => {
                let s = self.vf(fs);
                let r = vu::merge(self.vf(ft), [s[1], s[2], s[3], s[0]], dest);
                self.set_vf(ft, r);
            }
            Lower::Mtir { it, fs, fsf } => {
                let x = self.vf(fs)[fsf as usize & 3];
                self.set_vi(it, x as u16);
            }
            Lower::Mfir { dest, ft, is } => {
                let x = self.vi(is) as i16 as i32 as u32;
                let r = vu::merge(self.vf(ft), [x; 4], dest);
                self.set_vf(ft, r);
            }
            Lower::Ialu { op, id, is, it } => {
                let (a, b) = (self.vi(is), self.vi(it));
                let r = match op {
                    isa::Ialu::Add => a.wrapping_add(b),
                    isa::Ialu::Sub => a.wrapping_sub(b),
                    isa::Ialu::And => a & b,
                    isa::Ialu::Or => a | b,
                };
                self.set_vi(id, r);
            }
            Lower::Iaddi { it, is, imm } => {
                let r = self.vi(is).wrapping_add(imm as i16 as u16);
                self.set_vi(it, r);
            }
            Lower::Iaddiu { it, is, imm, sub } => {
                let a = self.vi(is);
                let r = if sub {
                    a.wrapping_sub(imm)
                } else {
                    a.wrapping_add(imm)
                };
                self.set_vi(it, r);
            }
            Lower::Lq { dest, ft, is, imm } => {
                let v = self.load_q_ref(ix(self, is, imm));
                let r = vu::merge(self.vf(ft), v, dest);
                self.set_vf(ft, r);
            }
            Lower::Sq { dest, fs, it, imm } => {
                let at = ix(self, it, imm);
                self.store_q_ref(at, self.vf(fs), dest);
            }
            Lower::Lqx { step, dest, ft, is } => {
                let n = self.step_vi_ref(step, is);
                let v = self.load_q_ref(n);
                let r = vu::merge(self.vf(ft), v, dest);
                self.set_vf(ft, r);
            }
            Lower::Sqx { step, dest, fs, it } => {
                let n = self.step_vi_ref(step, it);
                self.store_q_ref(n, self.vf(fs), dest);
            }
            Lower::Ilw { dest, it, is, imm } => {
                let lane = (0..4).find(|&l| dest & vu::lane_bit(l) != 0).unwrap_or(0);
                let x = self.load_q_ref(ix(self, is, imm))[lane];
                self.set_vi(it, x as u16);
            }
            Lower::Isw { dest, it, is, imm } => {
                let x = self.vi(it) as u32;
                let at = ix(self, is, imm);
                self.store_q_ref(at, [x; 4], dest);
            }
            Lower::Branch {
                cond,
                it,
                is,
                off,
                link: l,
            } => {
                let (a, b) = (self.vi(is) as i16, self.vi(it) as i16);
                let taken = match cond {
                    Cond::Always => true,
                    Cond::Eq => a == b,
                    Cond::Ne => a != b,
                    Cond::Ltz => a < 0,
                    Cond::Gtz => a > 0,
                    Cond::Lez => a <= 0,
                    Cond::Gez => a >= 0,
                };
                if l {
                    self.set_vi(it, link as u16);
                }
                let t = pc.wrapping_add(8).wrapping_add((off as i32 * 8) as u32) & mask;
                return taken.then_some(t);
            }
            Lower::Jump { it, is, link: l } => {
                // Read the target before the link write (JALR vi1, vi1).
                let t = (self.vi(is) as u32).wrapping_mul(8) & mask;
                if l {
                    self.set_vi(it, link as u16);
                }
                return Some(t);
            }
            Lower::Div {
                op,
                fs,
                fsf,
                ft,
                ftf,
            } => {
                let s = self.vf(fs)[fsf as usize & 3];
                let t = self.vf(ft)[ftf as usize & 3];
                let (q, invalid, div0) = vu::div_unit(op, s, t);
                let lat = match op {
                    VuDiv::Div => REF_DIV_CYCLES,
                    VuDiv::Sqrt => REF_SQRT_CYCLES,
                    VuDiv::Rsqrt => REF_RSQRT_CYCLES,
                };
                self.q_pending = Some((self.cycle + lat, q));
                self.status = vu::status_div(self.status, invalid, div0);
            }
            Lower::WaitQ | Lower::WaitP => {}
            Lower::Efu { op, fs, fsf } => {
                let v = self.vf(fs);
                let sq = |x: u32| pf::mul(x, x);
                let len2 = || pf::add(pf::add(sq(v[0]), sq(v[1])), sq(v[2]));
                let x = v[fsf as usize & 3];
                self.p = match op {
                    Efu::Esadd => len2(),
                    Efu::Ersadd => pf::div(ONE, len2()),
                    Efu::Eleng => pf::sqrt(len2()),
                    Efu::Erleng => pf::rsqrt(ONE, len2()),
                    Efu::Esum => pf::add(pf::add(pf::add(v[0], v[1]), v[2]), v[3]),
                    Efu::Ercpr => pf::div(ONE, x),
                    Efu::Esqrt => pf::sqrt(x),
                    Efu::Ersqrt => pf::rsqrt(ONE, x),
                };
            }
            Lower::Mfp { dest, ft } => {
                let r = vu::merge(self.vf(ft), [self.p; 4], dest);
                self.set_vf(ft, r);
            }
            Lower::R {
                op,
                dest,
                ft,
                fs,
                fsf,
            } => {
                let x = self.vf(fs)[fsf as usize & 3] & 0x7F_FFFF;
                match op {
                    Rop::Rinit => self.r = x,
                    Rop::Rxor => self.r = (self.r ^ x) & 0x7F_FFFF,
                    Rop::Rget | Rop::Rnext => {
                        if op == Rop::Rnext {
                            self.r = rnext(self.r);
                        }
                        let r = vu::merge(self.vf(ft), [self.r_float(); 4], dest);
                        self.set_vf(ft, r);
                    }
                }
            }
            Lower::Flag { op, it, is, imm } => {
                let m = self.vi(is) as u32;
                let (clip, st, mac) = (
                    self.clip_visible() & 0xFF_FFFF,
                    self.status & 0xFFF,
                    self.mac & 0xFFFF,
                );
                let r = match op {
                    FlagOp::Fcset => {
                        self.clip_q.clear();
                        self.clip = imm & 0xFF_FFFF;
                        return None;
                    }
                    FlagOp::Fsset => {
                        self.status = (self.status & 0x03F) | (imm & 0xFC0);
                        return None;
                    }
                    FlagOp::Fceq => (clip == imm) as u32,
                    FlagOp::Fcand => (clip & imm != 0) as u32,
                    FlagOp::Fcor => ((clip | imm) == 0xFF_FFFF) as u32,
                    FlagOp::Fcget => clip & 0xFFF,
                    FlagOp::Fseq => (st == imm) as u32,
                    FlagOp::Fsand => st & imm,
                    FlagOp::Fsor => st | imm,
                    FlagOp::Fmeq => (mac == m) as u32,
                    FlagOp::Fmand => mac & m,
                    FlagOp::Fmor => mac | m,
                };
                // FCEQ/FCAND/FCOR always write vi1.
                let dst = match op {
                    FlagOp::Fceq | FlagOp::Fcand | FlagOp::Fcor => 1,
                    _ => it,
                };
                self.set_vi(dst, r as u16);
            }
            Lower::Xgkick { is } => self.xgkick_ref(self.vi(is)),
            Lower::Xtop { it, itop } => {
                let x = if itop { self.itop } else { self.top };
                self.set_vi(it, x & 0x3FF);
            }
        }
        None
    }

    /// XGKICK: copies the GIF packet starting at qword `addr & 0x3FF` into
    /// `gif_out` (whole packet at once, no timing). At most 1024 qwords.
    fn xgkick_ref(&mut self, addr: u16) {
        const CAP: usize = 1024;
        let qwords = self.data.len() / 16;
        let mut q = (addr as usize & 0x3FF) % qwords;
        let mut n = 0usize;
        let take = |s: &mut Self, q: &mut usize, n: &mut usize| -> Option<[u8; 16]> {
            if *n >= CAP {
                return None;
            }
            let mut b = [0u8; 16];
            b.copy_from_slice(&s.data[*q * 16..*q * 16 + 16]);
            s.gif_out.push(b);
            *q = (*q + 1) % qwords;
            *n += 1;
            Some(b)
        };
        loop {
            let Some(tag) = take(self, &mut q, &mut n) else {
                return;
            };
            let lo = u64::from_le_bytes(tag[..8].try_into().unwrap());
            let nloop = (lo & 0x7FFF) as usize;
            let eop = lo >> 15 & 1 != 0;
            let flg = lo >> 58 & 3;
            let nreg = match (lo >> 60) as usize {
                0 => 16,
                r => r,
            };
            let data = match flg {
                0 => nloop * nreg,
                1 => (nloop * nreg).div_ceil(2),
                _ => nloop,
            };
            for _ in 0..data {
                if take(self, &mut q, &mut n).is_none() {
                    return;
                }
            }
            if eop {
                return;
            }
        }
    }

    /// The qword index of an LQI/SQI/LQD/SQD access, updating vi `n`.
    fn step_vi_ref(&mut self, step: isa::Step, n: u8) -> u32 {
        let v = self.vi(n);
        match step {
            isa::Step::PostInc => {
                self.set_vi(n, v.wrapping_add(1));
                v as u32
            }
            isa::Step::PreDec => {
                let d = v.wrapping_sub(1);
                self.set_vi(n, d);
                d as u32
            }
        }
    }

    fn apply_ref(&mut self, e: Effect) {
        if let Some((n, v)) = e.vf {
            self.set_vf(n, v);
        }
        if let Some(a) = e.acc {
            self.acc = a;
        }
        if let Some((mac, status)) = e.flags {
            self.mac = mac;
            self.status = status;
        }
        if let Some(c) = e.clip {
            self.clip_write(c);
        }
    }
}
