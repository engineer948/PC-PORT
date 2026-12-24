// SPDX-License-Identifier: GPL-3.0-or-later
//! GIF packet parser (D39): GIFtag + PACKED / REGLIST / IMAGE data.
//!
//! GIFtag (128 bits): NLOOP 0..14, EOP 15, PRE 46, PRIM 47..57, FLG 58..59
//! (0 PACKED, 1 REGLIST, 2 IMAGE, 3 = IMAGE as well), NREG 60..63 (0 = 16),
//! REGS 64..127 (4-bit descriptors). UNVERIFIED (see crate docs).

use crate::{bits, reg, Gs};

/// PACKED register descriptors.
const D_PRIM: u8 = 0x0;
const D_RGBAQ: u8 = 0x1;
const D_ST: u8 = 0x2;
const D_UV: u8 = 0x3;
const D_XYZF2: u8 = 0x4;
const D_XYZ2: u8 = 0x5;
const D_XYZF3: u8 = 0xC;
const D_XYZ3: u8 = 0xD;
const D_AD: u8 = 0xE;
const D_NOP: u8 = 0xF;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Mode {
    #[default]
    Tag,
    Packed,
    Reglist,
    Image,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GifState {
    mode: Mode,
    /// Remaining loops and the current register index of this tag.
    nloop: u32,
    nreg: u32,
    regs: u64,
    idx: u32,
    /// Last Q from ST (PACKED RGBAQ takes Q from it).
    q: u32,
    /// GIFtags seen.
    pub tags: u64,
}

impl Gs {
    /// True between packets (the next qword is read as a GIFtag).
    pub fn gif_is_idle(&self) -> bool {
        self.gif.mode == Mode::Tag
    }

    /// Feeds consecutive qwords of GIF data: the same as calling
    /// [`Gs::gif_qword`] for each, but runs of IMAGE data go to
    /// [`Gs::image_qwords`] in one piece (one timing section per run).
    pub fn gif_qwords(&mut self, qs: &[[u8; 16]]) {
        // Primitives of the batch may be drawn together by band workers
        // (D120); everything is drawn before returning.
        self.begin_deferred();
        let mut i = 0;
        while i < qs.len() {
            if self.gif.mode == Mode::Image && !self.reference() {
                let n = (self.gif.nloop as usize).min(qs.len() - i);
                self.flush_draws();
                let t = self.tick();
                self.image_qwords(&qs[i..i + n]);
                self.tock(t, false);
                self.gif.nloop -= n as u32;
                if self.gif.nloop == 0 {
                    self.gif.mode = Mode::Tag;
                }
                i += n;
            } else {
                self.gif_qword(&qs[i]);
                i += 1;
            }
        }
        self.end_deferred();
    }

    /// Feeds one qword of GIF data (PATH3).
    pub fn gif_qword(&mut self, qw: &[u8; 16]) {
        let lo = u64::from_le_bytes(qw[..8].try_into().unwrap());
        let hi = u64::from_le_bytes(qw[8..].try_into().unwrap());
        match self.gif.mode {
            Mode::Tag => self.gif_tag(lo, hi),
            Mode::Packed => {
                let d = ((self.gif.regs >> (4 * self.gif.idx)) & 0xF) as u8;
                self.packed(d, lo, hi);
                self.next_reg();
            }
            Mode::Reglist => {
                for v in [lo, hi] {
                    if self.gif.mode != Mode::Reglist {
                        break; // an odd count ends mid-qword: the rest is padding
                    }
                    let d = ((self.gif.regs >> (4 * self.gif.idx)) & 0xF) as u8;
                    if d != D_AD && d != D_NOP {
                        self.write_reg(d, v);
                    }
                    self.next_reg();
                }
            }
            Mode::Image => {
                self.flush_draws();
                let t = self.tick();
                self.image_qword(qw);
                self.tock(t, false);
                self.gif.nloop -= 1;
                if self.gif.nloop == 0 {
                    self.gif.mode = Mode::Tag;
                }
            }
        }
    }

    fn gif_tag(&mut self, lo: u64, hi: u64) {
        self.gif.tags += 1;
        let nloop = bits(lo, 0, 15) as u32;
        if bits(lo, 46, 1) == 1 {
            self.write_reg(reg::PRIM, bits(lo, 47, 11));
        }
        let flg = bits(lo, 58, 2);
        let nreg = match bits(lo, 60, 4) as u32 {
            0 => 16,
            n => n,
        };
        self.gif.nloop = nloop;
        self.gif.nreg = nreg;
        self.gif.regs = hi;
        self.gif.idx = 0;
        self.gif.mode = match (nloop, flg) {
            (0, _) => Mode::Tag,
            (_, 0) => Mode::Packed,
            (_, 1) => Mode::Reglist,
            _ => Mode::Image,
        };
    }

    fn next_reg(&mut self) {
        self.gif.idx += 1;
        if self.gif.idx >= self.gif.nreg {
            self.gif.idx = 0;
            self.gif.nloop -= 1;
            if self.gif.nloop == 0 {
                self.gif.mode = Mode::Tag;
            }
        }
    }

    /// One PACKED qword for descriptor `d`, converted to the register format.
    fn packed(&mut self, d: u8, lo: u64, hi: u64) {
        match d {
            D_PRIM => self.write_reg(reg::PRIM, bits(lo, 0, 11)),
            D_RGBAQ => {
                let (r, g, b, a) = (
                    bits(lo, 0, 8),
                    bits(lo, 32, 8),
                    bits(hi, 0, 8),
                    bits(hi, 32, 8),
                );
                let v = r | g << 8 | b << 16 | a << 24 | (self.gif.q as u64) << 32;
                self.write_reg(reg::RGBAQ, v);
            }
            D_ST => {
                self.gif.q = hi as u32;
                self.write_reg(reg::ST, lo);
            }
            D_UV => self.write_reg(reg::UV, bits(lo, 0, 14) | bits(lo, 32, 14) << 16),
            D_XYZF2 | D_XYZ2 => {
                let (x, y) = (bits(lo, 0, 16), bits(lo, 32, 16));
                let adc = bits(hi, 47, 1) == 1;
                let v = if d == D_XYZF2 {
                    x | y << 16 | bits(hi, 4, 24) << 32 | bits(hi, 36, 8) << 56
                } else {
                    x | y << 16 | (hi & 0xFFFF_FFFF) << 32
                };
                let r = match (d == D_XYZF2, adc) {
                    (true, false) => reg::XYZF2,
                    (true, true) => reg::XYZF3,
                    (false, false) => reg::XYZ2,
                    (false, true) => reg::XYZ3,
                };
                self.write_reg(r, v);
            }
            D_XYZF3 | D_XYZ3 => {
                let v = bits(lo, 0, 16) | bits(lo, 32, 16) << 16 | (hi & 0xFFFF_FFFF) << 32;
                self.write_reg(if d == D_XYZF3 { reg::XYZF3 } else { reg::XYZ3 }, v);
            }
            D_AD => self.write_reg(bits(hi, 0, 8) as u8, lo),
            D_NOP => {}
            // TEX0, CLAMP, FOG: stored at their own register numbers.
            other => self.write_reg(other, lo),
        }
    }
}
