// SPDX-License-Identifier: GPL-3.0-or-later
//! GIF front end (D110): the guest-visible GS answers computed from the GIF
//! stream alone, without drawing.
//!
//! The only GS state a PS2 program can observe that GIF data changes is the
//! SIGNAL/FINISH event bits (CSR + their interrupts) and SIGLBLID (SIGNAL /
//! LABEL IDs). None of it depends on rasterization: it follows from the
//! GIFtag walk and the A+D register writes. [`GifFront`] walks the GIF data
//! exactly like [`crate::Gs::gif_qword`] (PACKED / REGLIST / IMAGE, NLOOP 0,
//! odd REGLIST counts) but only acts on SIGNAL, LABEL and FINISH, so the EE
//! side can answer CSR / SIGLBLID reads at once while the full [`crate::Gs`]
//! draws on another thread ([`crate::pipe::GsPipe`]). Tests compare it with
//! the `Gs` on random streams (the `Gs` is the oracle).

use crate::{bits, reg, EVENT_FINISH, EVENT_SIGNAL};

/// PACKED A+D descriptor (the only way to reach SIGNAL/LABEL/FINISH).
const D_AD: u64 = 0xE;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Mode {
    #[default]
    Tag,
    Packed,
    Reglist,
    Image,
}

/// GIFtag walker that tracks SIGNAL / LABEL / FINISH (see the module doc).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GifFront {
    mode: Mode,
    nloop: u32,
    nreg: u32,
    regs: u64,
    idx: u32,
    /// SIGLBLID: SIGID in bits 0..32, LBLID in bits 32..64 (as
    /// [`crate::Gs::siglblid`]; the EE also writes it directly).
    pub siglblid: u64,
    /// SIGNAL/FINISH events not yet taken ([`EVENT_SIGNAL`], [`EVENT_FINISH`]).
    pub events: u64,
}

impl GifFront {
    /// True between packets (the next qword is read as a GIFtag).
    pub fn is_idle(&self) -> bool {
        self.mode == Mode::Tag
    }

    /// Takes the pending SIGNAL/FINISH event bits.
    pub fn take_events(&mut self) -> u64 {
        std::mem::take(&mut self.events)
    }

    /// Walks consecutive qwords of GIF data (the same stream the `Gs` gets).
    pub fn feed(&mut self, qs: &[[u8; 16]]) {
        let mut i = 0;
        while i < qs.len() {
            if self.mode == Mode::Image {
                // IMAGE data never contains register writes: skip it whole.
                let n = (self.nloop as usize).min(qs.len() - i);
                self.nloop -= n as u32;
                if self.nloop == 0 {
                    self.mode = Mode::Tag;
                }
                i += n;
                continue;
            }
            let q = &qs[i];
            let lo = u64::from_le_bytes(q[..8].try_into().unwrap());
            let hi = u64::from_le_bytes(q[8..].try_into().unwrap());
            match self.mode {
                Mode::Tag => self.tag(lo, hi),
                Mode::Packed => {
                    if (self.regs >> (4 * self.idx)) & 0xF == D_AD {
                        self.write_reg(bits(hi, 0, 8) as u8, lo);
                    }
                    self.next_reg();
                }
                Mode::Reglist => {
                    // REGLIST descriptors name registers 0x0..0xD only (A+D
                    // and NOP are skipped): never SIGNAL/LABEL/FINISH.
                    for _ in 0..2 {
                        if self.mode != Mode::Reglist {
                            break;
                        }
                        self.next_reg();
                    }
                }
                Mode::Image => unreachable!(),
            }
            i += 1;
        }
    }

    fn tag(&mut self, lo: u64, hi: u64) {
        let nloop = bits(lo, 0, 15) as u32;
        let flg = bits(lo, 58, 2);
        self.nreg = match bits(lo, 60, 4) as u32 {
            0 => 16,
            n => n,
        };
        self.nloop = nloop;
        self.regs = hi;
        self.idx = 0;
        self.mode = match (nloop, flg) {
            (0, _) => Mode::Tag,
            (_, 0) => Mode::Packed,
            (_, 1) => Mode::Reglist,
            _ => Mode::Image,
        };
    }

    fn next_reg(&mut self) {
        self.idx += 1;
        if self.idx >= self.nreg {
            self.idx = 0;
            self.nloop -= 1;
            if self.nloop == 0 {
                self.mode = Mode::Tag;
            }
        }
    }

    /// The SIGNAL / LABEL / FINISH part of [`crate::Gs::write_reg`].
    fn write_reg(&mut self, addr: u8, v: u64) {
        match addr {
            reg::SIGNAL | reg::LABEL => {
                let sh = if addr == reg::SIGNAL { 0 } else { 32 };
                let m = (v >> 32) << sh;
                self.siglblid = (self.siglblid & !m) | ((v & 0xFFFF_FFFF) << sh & m);
                if addr == reg::SIGNAL {
                    self.events |= EVENT_SIGNAL;
                }
            }
            reg::FINISH => self.events |= EVENT_FINISH,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Gs;

    /// Small deterministic generator (no dependency).
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    fn q(lo: u64, hi: u64) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[..8].copy_from_slice(&lo.to_le_bytes());
        b[8..].copy_from_slice(&hi.to_le_bytes());
        b
    }

    /// A random GIF stream: tags of every format (NLOOP 0 included, odd
    /// REGLIST counts, NREG 0 = 16), A+D writes to SIGNAL / LABEL / FINISH
    /// and harmless registers, and some raw garbage qwords. Images are tiny
    /// PSMCT32 uploads (TRXDIR 0) so the `Gs` stays fast.
    fn stream(r: &mut Rng) -> Vec<[u8; 16]> {
        let mut v = Vec::new();
        for _ in 0..200 {
            let nloop = if r.below(8) == 0 { 0 } else { r.below(4) + 1 };
            let nreg = r.below(16);
            let flg = r.below(4);
            let mut regs = 0u64;
            for k in 0..16 {
                let d = match r.below(4) {
                    0 | 1 => D_AD,
                    2 => 0xF,
                    _ => r.below(16),
                };
                regs |= d << (4 * k);
            }
            let eop = r.below(2);
            v.push(q(nloop | eop << 15 | flg << 58 | nreg << 60, regs));
            let n = if nreg == 0 { 16 } else { nreg };
            let words = match flg {
                0 => nloop * n,
                1 => (nloop * n).div_ceil(2),
                _ => nloop,
            };
            for _ in 0..words {
                let addr = match r.below(6) {
                    0 => reg::SIGNAL,
                    1 => reg::LABEL,
                    2 => reg::FINISH,
                    3 => reg::SIGNAL | 0x80, // not SIGNAL: only the low 7 bits match
                    4 => reg::TEXA,
                    _ => r.below(256) as u8,
                };
                // Keep A+D to registers that would start transfers or
                // draws out: the `Gs` only needs to walk the stream.
                let addr = match addr {
                    reg::TRXDIR | reg::PRIM | reg::SCISSOR_1 | reg::SCISSOR_2 => reg::TEXA,
                    a => a,
                };
                let lo = r.next() & !0x7; // XYZ kicks: PRIM stays 0 (points)
                v.push(q(lo, addr as u64 | (r.next() & !0xFF) & 0xFFFF_FF00));
            }
        }
        v
    }

    #[test]
    fn front_matches_the_gs_on_random_streams() {
        let mut r = Rng(0x1234_5678_9ABC_DEF1);
        let mut signals = 0;
        for seed in 0..40 {
            r.0 ^= seed;
            let s = stream(&mut r);
            let mut gs = Gs::default();
            // Scissor everything away: kicks draw nothing (fast).
            gs.write_reg(reg::SCISSOR_1, 0);
            gs.write_reg(reg::SCISSOR_2, 0);
            let mut f = GifFront::default();
            let mut i = 0;
            while i < s.len() {
                let n = (r.below(9) as usize + 1).min(s.len() - i);
                gs.gif_qwords(&s[i..i + n]);
                f.feed(&s[i..i + n]);
                i += n;
                assert_eq!(f.is_idle(), gs.gif_is_idle(), "seed {seed} at {i}");
                let (a, b) = (f.take_events(), gs.take_events());
                assert_eq!(a, b, "events, seed {seed} at {i}");
                signals += (a & EVENT_SIGNAL != 0) as u32;
                assert_eq!(f.siglblid, gs.siglblid, "siglblid, seed {seed} at {i}");
            }
        }
        assert!(signals > 100, "{signals}");
    }
}
