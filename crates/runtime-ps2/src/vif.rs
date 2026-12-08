// SPDX-License-Identifier: GPL-3.0-or-later
//! VIF1 (DECISIONS D62), part 1: VIFcode state machine on a stream of 32-bit
//! words from DMA channel 1. MPG loads VU1 micro memory, MSCAL/MSCALF/MSCNT
//! run VU1 at once to its end (instant model), DIRECT/DIRECTHL pass qwords
//! to the GIF (PATH2). UNPACK (SCHEDULE 6) and unknown codes stop the VIF.
//!
//! Codes and register semantics are from memory of public PS2 hardware
//! descriptions, UNVERIFIED (LESSONS "Unverified assumptions").

use pc_port_arch_vu::{Stop, Vu};

/// Maximum pairs a microprogram started by VIF1 may run (instant model).
pub const VU1_STEP_BUDGET: u64 = 1 << 20;

/// What the VIF is waiting for (the data words of a command).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Pending {
    /// Next word is a VIFcode.
    #[default]
    Code,
    /// STMASK: 1 word.
    Mask,
    /// STROW (`col` false) / STCOL: `left` of 4 words remaining.
    RowCol { col: bool, left: u8 },
    /// MPG: `left` words (2 per pair) to byte address `addr` of micro memory.
    Mpg { addr: u32, left: u32 },
    /// DIRECT/DIRECTHL: `left` words of GIF data (`buf` collects a qword).
    Direct { left: u32 },
}

/// Something the VIF wants done outside itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VifOut {
    /// A qword for the GIF (PATH2).
    Gif([u8; 16]),
}

/// VIF1 state (D62).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Vif1 {
    pending: Pending,
    /// Partial qword of DIRECT data.
    buf: Vec<u8>,
    /// CYCLE: CL (bits 0..8) and WL (bits 8..16).
    pub cl: u8,
    pub wl: u8,
    pub mode: u8,
    pub mask: u32,
    pub row: [u32; 4],
    pub col: [u32; 4],
    pub mark: u16,
    pub base: u16,
    pub ofst: u16,
    pub tops: u16,
    pub itops: u16,
    /// Double-buffer flag (STAT.DBF).
    pub dbf: bool,
    /// MSKPATH3 state.
    pub mask_path3: bool,
    /// Last VIFcode.
    pub code: u32,
    /// Set when an unsupported VIFcode stopped the VIF (the code word).
    pub stopped: Option<u32>,
    /// Words dropped after a stop.
    pub dropped: u64,
    /// Last VU1 run that did not end with its E bit.
    pub vu_stop: Option<Stop>,
    /// Microprograms started (MSCAL/MSCALF/MSCNT).
    pub vu_runs: u64,
    /// Pair budget of one microprogram run (0 = [`VU1_STEP_BUDGET`]).
    pub vu_budget: u64,
}

impl Vif1 {
    /// Feeds one word. VU1 is started/continued through `vu`; GIF qwords
    /// are pushed to `out`.
    pub fn word(&mut self, w: u32, vu: &mut Vu, out: &mut Vec<VifOut>) {
        if self.stopped.is_some() {
            self.dropped += 1;
            return;
        }
        match self.pending {
            Pending::Code => self.command(w, vu),
            Pending::Mask => {
                self.mask = w;
                self.pending = Pending::Code;
            }
            Pending::RowCol { col, left } => {
                let i = (4 - left) as usize;
                if col {
                    self.col[i] = w;
                } else {
                    self.row[i] = w;
                }
                self.pending = if left > 1 {
                    Pending::RowCol {
                        col,
                        left: left - 1,
                    }
                } else {
                    Pending::Code
                };
            }
            Pending::Mpg { addr, left } => {
                let m = vu.micro.len() as u32 - 1;
                for (k, b) in w.to_le_bytes().into_iter().enumerate() {
                    vu.micro[((addr + k as u32) & m) as usize] = b;
                }
                self.pending = if left > 1 {
                    Pending::Mpg {
                        addr: (addr + 4) & m,
                        left: left - 1,
                    }
                } else {
                    Pending::Code
                };
            }
            Pending::Direct { left } => {
                self.buf.extend_from_slice(&w.to_le_bytes());
                if self.buf.len() == 16 {
                    let q: [u8; 16] = self.buf[..].try_into().unwrap();
                    self.buf.clear();
                    out.push(VifOut::Gif(q));
                }
                self.pending = if left > 1 {
                    Pending::Direct { left: left - 1 }
                } else {
                    Pending::Code
                };
            }
        }
    }

    fn command(&mut self, w: u32, vu: &mut Vu) {
        self.code = w;
        let cmd = (w >> 24) & 0x7F; // bit 7 = interrupt request (not modelled)
        let num = (w >> 16) & 0xFF;
        let imm = w & 0xFFFF;
        match cmd {
            0x00 | 0x10 | 0x11 | 0x13 => {}
            0x01 => {
                self.cl = imm as u8;
                self.wl = (imm >> 8) as u8;
            }
            0x02 => {
                self.ofst = (imm & 0x3FF) as u16;
                self.dbf = false;
                self.tops = self.base;
            }
            0x03 => self.base = (imm & 0x3FF) as u16,
            0x04 => self.itops = (imm & 0x3FF) as u16,
            0x05 => self.mode = (imm & 3) as u8,
            0x06 => self.mask_path3 = imm & 0x8000 != 0,
            0x07 => self.mark = imm as u16,
            0x14 | 0x15 | 0x17 => self.run_vu(vu, (cmd != 0x17).then_some(imm * 8)),
            0x20 => self.pending = Pending::Mask,
            0x30 | 0x31 => {
                self.pending = Pending::RowCol {
                    col: cmd == 0x31,
                    left: 4,
                }
            }
            0x4A => {
                let pairs = if num == 0 { 256 } else { num };
                let m = vu.micro.len() as u32 - 1;
                self.pending = Pending::Mpg {
                    addr: (imm * 8) & m,
                    left: pairs * 2,
                };
            }
            0x50 | 0x51 => {
                let q = if imm == 0 { 65536 } else { imm };
                self.buf.clear();
                self.pending = Pending::Direct { left: q * 4 };
            }
            _ => self.stopped = Some(w),
        }
    }

    /// MSCAL/MSCALF (`start` = byte address) or MSCNT (`None`): hand over
    /// TOP/ITOP, flip the double buffer, run VU1 to its end (D62).
    fn run_vu(&mut self, vu: &mut Vu, start: Option<u32>) {
        vu.itop = self.itops;
        vu.top = self.tops;
        self.dbf = !self.dbf;
        self.tops = self.base + if self.dbf { self.ofst } else { 0 };
        match start {
            Some(pc) => vu.start(pc),
            None => {
                let pc = vu.pc;
                vu.start(pc);
            }
        }
        self.vu_runs += 1;
        let budget = if self.vu_budget == 0 {
            VU1_STEP_BUDGET
        } else {
            self.vu_budget
        };
        match vu.run(budget) {
            Stop::Ended => self.vu_stop = None,
            s => self.vu_stop = Some(s),
        }
    }

    /// Whether the VIF is between commands (no data words outstanding).
    pub fn idle(&self) -> bool {
        self.pending == Pending::Code
    }

    /// Register values for the EE view (D62): (offset from 0x1000_3C00,
    /// value).
    pub fn registers(&self) -> Vec<(u32, u32)> {
        let stat = (!self.idle() as u32) // VPS: waiting for data (simplified)
            | (self.dbf as u32) << 7
            | (self.stopped.is_some() as u32) << 13; // ER1: reserved code
        let mut r = vec![
            (0x00, stat),
            (0x30, self.mark as u32),
            (0x40, self.cl as u32 | (self.wl as u32) << 8),
            (0x50, self.mode as u32),
            (0x70, self.mask),
            (0x80, self.code),
            (0x90, self.itops as u32),
            (0xA0, self.base as u32),
            (0xB0, self.ofst as u32),
            (0xC0, self.tops as u32),
        ];
        for i in 0..4 {
            r.push((0x100 + 0x10 * i as u32, self.row[i]));
            r.push((0x140 + 0x10 * i as u32, self.col[i]));
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pc_port_arch_vu::VuKind;

    const NOP_U: u32 = 0x0000_02FF;
    const BIT_E: u32 = 1 << 30;

    fn feed(v: &mut Vif1, vu: &mut Vu, words: &[u32]) -> Vec<VifOut> {
        let mut out = Vec::new();
        for &w in words {
            v.word(w, vu, &mut out);
        }
        out
    }

    #[test]
    fn mpg_then_mscal_runs_the_microprogram() {
        let (mut v, mut vu) = (Vif1::default(), Vu::new(VuKind::Vu1));
        // Pair 0: IADDIU vi1, vi0, 7. Pair 1: XTOP vi2 + E. Pair 2: ISW.x
        // vi1, 0(vi2) (E delay slot) — stores 7 at qword TOP.
        let iaddiu = 0x08 << 25 | 1 << 16 | 7;
        let xtop = 0x8000_0000 | 2 << 16 | (0x68 >> 2) << 6 | 0x3C;
        let isw = 0x05 << 25 | 8 << 21 | 1 << 16 | 2 << 11;
        let out = feed(
            &mut v,
            &mut vu,
            &[
                0x0300_0010, // BASE 0x10
                0x0200_0020, // OFFSET 0x20 (TOPS = BASE)
                0x0400_0005, // ITOP 5
                0x4A03_0004, // MPG 3 pairs at pair 4
                iaddiu,
                NOP_U,
                xtop,
                NOP_U | BIT_E,
                isw,
                NOP_U,
                0x1400_0004, // MSCAL pair 4
                0x1500_0004, // MSCALF pair 4 again
            ],
        );
        assert!(out.is_empty());
        assert_eq!(vu.fetch(32), (iaddiu, NOP_U));
        // First run: TOP = 0x10 → word at qword 0x10 = 7; DBF flipped.
        assert_eq!(vu.data_read(0x10 * 16, 4), 7);
        assert_eq!(v.vu_runs, 2);
        assert_eq!(vu.itop, 5);
        // After two runs: DBF back to 0, TOPS = BASE; the second run saw
        // TOP = BASE + OFST and stored there.
        assert_eq!(vu.top, 0x30);
        assert_eq!(vu.data_read(0x30 * 16, 4), 7);
        assert_eq!(v.vu_stop, None);
        assert!(!v.dbf);
        assert_eq!(v.tops, 0x10);
        assert!(v.idle() && v.stopped.is_none());
    }

    #[test]
    fn direct_passes_qwords_and_unpack_stops() {
        let (mut v, mut vu) = (Vif1::default(), Vu::new(VuKind::Vu1));
        let out = feed(
            &mut v,
            &mut vu,
            &[0, 0, 0, 0x5000_0001, 1, 2, 3, 4, 0x6C01_0000, 9, 9],
        );
        let mut q = [0u8; 16];
        for (i, x) in [1u32, 2, 3, 4].iter().enumerate() {
            q[4 * i..4 * i + 4].copy_from_slice(&x.to_le_bytes());
        }
        assert_eq!(out, vec![VifOut::Gif(q)]);
        assert_eq!(v.stopped, Some(0x6C01_0000));
        assert_eq!(v.dropped, 2);
    }
}
