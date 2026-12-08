// SPDX-License-Identifier: GPL-3.0-or-later
//! VU state and reference interpreter (oracle), D59.

use crate::isa::{self, Cond, Efu, FlagOp, Lower, Rop, UnOp, Upper};
use pc_port_ir::ps2float as pf;
use pc_port_ir::ps2vu::{self as vu, Vec4};

/// 1.0 as a float bit pattern (vf0.w).
const ONE: u32 = 0x3F80_0000;
/// vf0 = (0, 0, 0, 1.0); reads always give this, writes are dropped.
pub const VF0: Vec4 = [0, 0, 0, ONE];

/// Which unit: sets the memory sizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VuKind {
    /// 4 KiB micro memory, 4 KiB data memory.
    Vu0,
    /// 16 KiB micro memory, 16 KiB data memory.
    Vu1,
}

impl VuKind {
    /// Size in bytes of each of the two memories.
    pub fn mem_size(self) -> usize {
        match self {
            VuKind::Vu0 => 4 * 1024,
            VuKind::Vu1 => 16 * 1024,
        }
    }
}

/// Why [`Vu::run`] / [`Vu::step`] stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The pair after an E-bit pair (its delay slot) has executed.
    Ended,
    /// The step budget ran out; the unit can be resumed.
    StepLimit,
    /// A reserved upper word at `pc` (byte address in micro memory). No
    /// state was changed by that pair.
    Reserved { pc: u32, upper: u32 },
    /// A lower operation that is not implemented yet (SCHEDULE 4). No state
    /// was changed by that pair.
    Unimplemented { pc: u32, lower: u32 },
}

/// Full state of one vector unit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vu {
    pub kind: VuKind,
    /// vf0..vf31; `vf[0]` is ignored (always [`VF0`]).
    pub vf: [Vec4; 32],
    /// vi0..vi15; `vi[0]` is ignored (always 0).
    pub vi: [u16; 16],
    pub acc: Vec4,
    pub i: u32,
    pub q: u32,
    pub p: u32,
    /// R register (23-bit mantissa of the random generator, 0x3F80_0000 |
    /// r reads as a float in [1, 2)).
    pub r: u32,
    /// MAC flag (16 bits), status flag (12 bits), clip flag (24 bits); same
    /// layout as VU0 macro mode (D54).
    pub mac: u32,
    pub status: u32,
    pub clip: u32,
    /// Byte address of the next pair in micro memory (multiple of 8).
    pub pc: u32,
    /// Byte address of the pair after `pc` (a branch delay slot sets it to
    /// the branch target, D61).
    pub npc: u32,
    /// VIF1 TOP / ITOP registers read by XTOP / XITOP (10 bits; set by
    /// VIF1, SCHEDULE 5).
    pub top: u16,
    pub itop: u16,
    /// Whether the unit is running (set by [`Vu::start`], cleared on end).
    pub running: bool,
    /// Set after an E-bit pair: the next pair is the last one.
    end_pending: bool,
    pub micro: Vec<u8>,
    pub data: Vec<u8>,
    /// GIF qwords kicked by XGKICK (PATH1), drained by VIF1.
    pub gif_out: Vec<[u8; 16]>,
}

impl Vu {
    pub fn new(kind: VuKind) -> Self {
        let n = kind.mem_size();
        Vu {
            kind,
            vf: [[0; 4]; 32],
            vi: [0; 16],
            acc: [0; 4],
            i: 0,
            q: 0,
            p: 0,
            r: 0,
            mac: 0,
            status: 0,
            clip: 0,
            pc: 0,
            npc: 8,
            top: 0,
            itop: 0,
            running: false,
            end_pending: false,
            micro: vec![0; n],
            data: vec![0; n],
            gif_out: Vec::new(),
        }
    }

    /// vf register `n` as the unit reads it (vf0 hard-wired).
    pub fn vf(&self, n: u8) -> Vec4 {
        if n & 31 == 0 {
            VF0
        } else {
            self.vf[n as usize & 31]
        }
    }

    /// Writes vf `n` (writes to vf0 are dropped).
    pub fn set_vf(&mut self, n: u8, v: Vec4) {
        if n & 31 != 0 {
            self.vf[n as usize & 31] = v;
        }
    }

    /// vi register `n` (vi0 = 0).
    pub fn vi(&self, n: u8) -> u16 {
        if n & 15 == 0 {
            0
        } else {
            self.vi[n as usize & 15]
        }
    }

    /// Writes vi `n` (writes to vi0 are dropped).
    pub fn set_vi(&mut self, n: u8, v: u16) {
        if n & 15 != 0 {
            self.vi[n as usize & 15] = v;
        }
    }

    /// The pair at byte address `pc` (wrapped into micro memory, aligned to
    /// 8): (lower, upper).
    pub fn fetch(&self, pc: u32) -> (u32, u32) {
        let a = (pc as usize & !7) & (self.micro.len() - 1);
        let w = |o: usize| u32::from_le_bytes(self.micro[a + o..a + o + 4].try_into().unwrap());
        (w(0), w(4))
    }

    /// Stores a pair at byte address `pc` (test/loader helper).
    pub fn put_pair(&mut self, pc: u32, lower: u32, upper: u32) {
        let a = (pc as usize & !7) & (self.micro.len() - 1);
        self.micro[a..a + 4].copy_from_slice(&lower.to_le_bytes());
        self.micro[a + 4..a + 8].copy_from_slice(&upper.to_le_bytes());
    }

    /// Starts a microprogram at byte address `pc` (MSCAL/CMSAR take a
    /// pair index ×8; callers convert).
    pub fn start(&mut self, pc: u32) {
        self.pc = pc & !7 & (self.micro.len() as u32 - 1);
        self.npc = self.next_pc(self.pc);
        self.running = true;
        self.end_pending = false;
    }

    /// The pair address after `pc` (wraps in micro memory).
    fn next_pc(&self, pc: u32) -> u32 {
        pc.wrapping_add(8) & (self.micro.len() as u32 - 1)
    }

    /// The R register as a float in [1, 2).
    pub fn r_float(&self) -> u32 {
        ONE | (self.r & 0x7F_FFFF)
    }

    /// Runs at most `max_steps` pairs. Stops early at the end of the
    /// microprogram or on an unimplemented/reserved instruction (the unit
    /// stays at that pc, `running` stays true).
    pub fn run(&mut self, max_steps: u64) -> Stop {
        for _ in 0..max_steps {
            match self.step() {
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
    pub fn step(&mut self) -> Result<bool, Stop> {
        let pc = self.pc;
        let (lw, uw) = self.fetch(pc);
        let upper = isa::decode_upper(uw);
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
        let effect = self.upper(upper);
        // The lower op runs before `effect` is applied, so it sees the
        // pre-pair registers and the upper result wins on the same vf.
        let target = match lower {
            Some(l) => self.lower(l, pc),
            None => None,
        };
        self.apply(effect);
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
            return Ok(false);
        }
        if uw & isa::BIT_E != 0 {
            self.end_pending = true;
        }
        Ok(true)
    }

    /// Computes an upper operation from the current state without writing.
    fn upper(&self, u: Upper) -> Effect {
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
    fn qaddr(&self, index: u32) -> u32 {
        index.wrapping_mul(16) & (self.data.len() as u32 - 1)
    }

    fn load_q(&self, index: u32) -> Vec4 {
        let a = self.qaddr(index);
        std::array::from_fn(|l| self.data_read(a + 4 * l as u32, 4) as u32)
    }

    /// Stores the lanes of `v` selected by `dest` at qword `index`.
    fn store_q(&mut self, index: u32, v: Vec4, dest: u8) {
        let a = self.qaddr(index);
        for (l, &x) in v.iter().enumerate() {
            if dest & vu::lane_bit(l) != 0 {
                self.data_write(a + 4 * l as u32, 4, x as u128);
            }
        }
    }

    /// Executes a lower operation (D60, D61) of the pair at `pc` directly on
    /// the state. Returns the target byte address of a taken branch.
    fn lower(&mut self, l: Lower, pc: u32) -> Option<u32> {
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
                let v = self.load_q(ix(self, is, imm));
                let r = vu::merge(self.vf(ft), v, dest);
                self.set_vf(ft, r);
            }
            Lower::Sq { dest, fs, it, imm } => {
                let at = ix(self, it, imm);
                self.store_q(at, self.vf(fs), dest);
            }
            Lower::Lqx { step, dest, ft, is } => {
                let n = self.step_vi(step, is);
                let v = self.load_q(n);
                let r = vu::merge(self.vf(ft), v, dest);
                self.set_vf(ft, r);
            }
            Lower::Sqx { step, dest, fs, it } => {
                let n = self.step_vi(step, it);
                self.store_q(n, self.vf(fs), dest);
            }
            Lower::Ilw { dest, it, is, imm } => {
                let lane = (0..4).find(|&l| dest & vu::lane_bit(l) != 0).unwrap_or(0);
                let x = self.load_q(ix(self, is, imm))[lane];
                self.set_vi(it, x as u16);
            }
            Lower::Isw { dest, it, is, imm } => {
                let x = self.vi(it) as u32;
                let at = ix(self, is, imm);
                self.store_q(at, [x; 4], dest);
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
                self.q = q;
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
                    self.clip & 0xFF_FFFF,
                    self.status & 0xFFF,
                    self.mac & 0xFFFF,
                );
                let r = match op {
                    FlagOp::Fcset => {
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
            Lower::Xgkick { is } => self.xgkick(self.vi(is)),
            Lower::Xtop { it, itop } => {
                let x = if itop { self.itop } else { self.top };
                self.set_vi(it, x & 0x3FF);
            }
        }
        None
    }

    /// XGKICK: copies the GIF packet starting at qword `addr & 0x3FF` into
    /// `gif_out` (whole packet at once, no timing). At most 1024 qwords.
    fn xgkick(&mut self, addr: u16) {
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
    fn step_vi(&mut self, step: isa::Step, n: u8) -> u32 {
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

    fn apply(&mut self, e: Effect) {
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
            self.clip = c;
        }
    }

    /// Reads `n` (1..=16) bytes little-endian from data memory at byte
    /// address `a` (wrapped). Used by the EE-side MMIO window.
    pub fn data_read(&self, a: u32, n: u32) -> u128 {
        let mask = self.data.len() - 1;
        (0..n as usize).fold(0u128, |v, k| {
            v | (self.data[(a as usize + k) & mask] as u128) << (8 * k)
        })
    }

    /// Writes `n` bytes little-endian to data memory at byte address `a`.
    pub fn data_write(&mut self, a: u32, n: u32, v: u128) {
        let mask = self.data.len() - 1;
        for k in 0..n as usize {
            self.data[(a as usize + k) & mask] = (v >> (8 * k)) as u8;
        }
    }
}

/// One RNEXT step of the 23-bit R shift register (D61): new bit 0 = bit 4 ^
/// bit 22, then shift left by one. Tap positions as in PCSX2
/// (GPL-3.0-or-later, `pcsx2/VUops.cpp` `AdvanceLFSR`, see CREDITS.md); not
/// verified on hardware.
pub fn rnext(r: u32) -> u32 {
    let bit = ((r >> 4) ^ (r >> 22)) & 1;
    ((r << 1) | bit) & 0x7F_FFFF
}

/// Pending writes of an upper operation.
#[derive(Clone, Copy, Debug, Default)]
struct Effect {
    vf: Option<(u8, Vec4)>,
    acc: Option<Vec4>,
    /// (MAC, status).
    flags: Option<(u32, u32)>,
    clip: Option<u32>,
}
