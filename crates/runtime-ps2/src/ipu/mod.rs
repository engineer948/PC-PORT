// SPDX-License-Identifier: GPL-3.0-or-later
//! The PS2 IPU (image processing unit, D125): an MPEG-2 macroblock decoder
//! with an 8-qword input FIFO fed by DMA channel 4 (toIPU) or the FIFO window
//! 0x1000_7010, and an 8-qword output FIFO drained by DMA channel 3
//! (fromIPU) or the window 0x1000_7000.
//!
//! Register layout, command words, FIFO/DMA flow control and command results
//! follow PCSX2's IPU (`pcsx2/IPU/IPU.cpp`, `IPU.h`, `IPU_Fifo.cpp`,
//! `IPUdma.cpp`, GPL-3.0-or-later; `IPU_MultiISA.cpp`, GPL-2.0-or-later;
//! master a06903e8, 2026-12-24), re-implemented in our own structure:
//!
//! * IPU_CMD (0x1000_2000): write = command (bits 28..31) + options; read =
//!   DATA (VDEC/FDEC result, else the next 32 bitstream bits) and BUSY
//!   (bit 63, VDEC/FDEC still running).
//! * IPU_CTRL (0x10): IFC 0..3, OFC 4..7, CBP 8..13, ECD 14, SCD 15, IDP
//!   16..17, AS 20, IVF 21, QST 22, MP1 23, PCT 24..26, RST 30 (write 1 =
//!   reset), BUSY 31. Writable: bits 16..17, 20..26, 30.
//! * IPU_BP (0x20): BP 0..6, IFC 8..11, FP 16..17.
//! * IPU_TOP (0x30): the next 32 bits; bit 63 = not valid yet.
//!
//! Commands run synchronously when their data is there (D125: no decode
//! timing). A command that runs out of input or output room stays BUSY and
//! continues when the FIFOs move; its end raises INTC cause 8 (IPU).

pub mod bits;
pub mod color;
pub mod mpeg;
pub mod vlc;

use bits::{BitIn, Feed, FIFO_QW};
use mpeg::{Mb8, Params};
use std::collections::VecDeque;

pub const IPU_CMD: u32 = 0x1000_2000;
pub const IPU_CTRL: u32 = 0x1000_2010;
pub const IPU_BP: u32 = 0x1000_2020;
pub const IPU_TOP: u32 = 0x1000_2030;
/// Register window size (4 registers of 16 bytes).
pub const IPU_REGS_LEN: u32 = 0x40;
pub const IPU_OUT_FIFO: u32 = 0x1000_7000;
pub const IPU_IN_FIFO: u32 = 0x1000_7010;
/// INTC cause of the IPU (command end).
pub const INTC_IPU: u32 = 8;
pub const DMA_FROM_IPU: usize = 3;
pub const DMA_TO_IPU: usize = 4;

/// Command codes (IPU_CMD bits 28..31).
pub const CMD_BCLR: u32 = 0;
pub const CMD_IDEC: u32 = 1;
pub const CMD_BDEC: u32 = 2;
pub const CMD_VDEC: u32 = 3;
pub const CMD_FDEC: u32 = 4;
pub const CMD_SETIQ: u32 = 5;
pub const CMD_SETVQ: u32 = 6;
pub const CMD_CSC: u32 = 7;
pub const CMD_PACK: u32 = 8;
pub const CMD_SETTH: u32 = 9;

pub const CTRL_ECD: u32 = 1 << 14;
pub const CTRL_SCD: u32 = 1 << 15;
pub const CTRL_RST: u32 = 1 << 30;
pub const CTRL_BUSY: u32 = 1 << 31;
/// Bits of IPU_CTRL the EE can write (IDP, AS, IVF, QST, MP1, PCT, RST).
const CTRL_WRITE_MASK: u32 = 0x47F3_0000;

const CHCR_STR: u32 = 1 << 8;
const CHCR_TIE: u32 = 1 << 7;
/// Tags followed per call at most (runaway chains).
const MAX_TAGS: u32 = 1 << 16;

/// One IPU DMA channel (index 0 = channel 3 fromIPU, 1 = channel 4 toIPU):
/// a copy of its registers while it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chan {
    pub chcr: u32,
    pub madr: u32,
    pub qwc: u32,
    pub tadr: u32,
    pub active: bool,
    /// Chain mode: the current tag ends the transfer after its data.
    ended: bool,
    asr: Vec<u32>,
    /// Finished since the device layer last looked (DMA-end to report).
    pub done: bool,
    /// Registers changed since the device layer last looked.
    pub dirty: bool,
    /// Qwords moved since the device layer last looked.
    pub moved: u64,
}

impl Chan {
    fn finish(&mut self) {
        self.active = false;
        self.done = true;
        self.dirty = true;
        self.chcr &= !CHCR_STR;
    }

    fn chain(&self) -> bool {
        (self.chcr >> 2) & 3 == 1
    }
}

/// EE RAM and scratchpad, for DMA.
struct Mem<'a> {
    ram: &'a mut [u8],
    spr: &'a mut [u8],
}

impl Mem<'_> {
    fn read(&self, a: u32) -> [u8; 16] {
        let mut q = [0u8; 16];
        if a & 0x8000_0000 != 0 {
            let o = (a as usize) & (self.spr.len() - 1) & !0xF;
            q.copy_from_slice(&self.spr[o..o + 16]);
        } else {
            let o = (a as usize) & (self.ram.len() - 1) & !0xF;
            q.copy_from_slice(&self.ram[o..o + 16]);
        }
        q
    }

    fn write(&mut self, a: u32, q: &[u8; 16]) {
        if a & 0x8000_0000 != 0 {
            let o = (a as usize) & (self.spr.len() - 1) & !0xF;
            self.spr[o..o + 16].copy_from_slice(q);
        } else {
            let o = (a as usize) & (self.ram.len() - 1) & !0xF;
            self.ram[o..o + 16].copy_from_slice(q);
        }
    }
}

/// Channel 4 as the input FIFO's data source: source chain / normal mode,
/// one qword at a time. The transfer ends when its last qword has entered
/// the FIFO.
struct ToIpu<'a, 'm> {
    ch: &'a mut Chan,
    mem: &'a Mem<'m>,
}

impl Feed for ToIpu<'_, '_> {
    fn next(&mut self) -> Option<[u8; 16]> {
        let ch = &mut *self.ch;
        for _ in 0..MAX_TAGS {
            if !ch.active {
                return None;
            }
            if ch.qwc > 0 {
                let q = self.mem.read(ch.madr);
                ch.madr = ch.madr.wrapping_add(16);
                ch.qwc -= 1;
                ch.moved += 1;
                ch.dirty = true;
                if ch.qwc == 0 && (!ch.chain() || ch.ended) {
                    ch.finish();
                }
                return Some(q);
            }
            if !ch.chain() || ch.ended {
                ch.finish();
                return None;
            }
            // Source chain tag: QWC 0..15, ID 28..30, IRQ 31, ADDR 32..62.
            let t = self.mem.read(ch.tadr);
            let t = u64::from_le_bytes(t[..8].try_into().unwrap());
            let (n, id, irq) = ((t & 0xFFFF) as u32, (t >> 28) & 7, (t >> 31) & 1 == 1);
            let addr = (t >> 32) as u32;
            ch.chcr = ch.chcr & 0xFFFF | (t as u32 & 0xFFFF_0000);
            let after = ch.tadr.wrapping_add(16);
            let (data, next, end) = match id {
                0 => (addr, after, true),                        // refe
                1 => (after, after.wrapping_add(16 * n), false), // cnt
                2 => (after, addr, false),                       // next
                3 | 4 => (addr, after, false),                   // ref, refs
                5 => {
                    if ch.asr.len() < 2 {
                        ch.asr.push(after.wrapping_add(16 * n));
                    }
                    (after, addr, false) // call
                }
                6 => match ch.asr.pop() {
                    Some(r) => (after, r, false),
                    None => (after, after, true),
                }, // ret
                _ => (after, ch.tadr, true), // end
            };
            ch.madr = data;
            ch.qwc = n;
            ch.tadr = next;
            ch.ended = end || (irq && ch.chcr & CHCR_TIE != 0);
            ch.dirty = true;
        }
        None
    }
}

/// Where a multi-unit command is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    /// First unit: skip FB bits, set up.
    #[default]
    Start,
    /// Decode the next macroblock (CSC/PACK: convert the next one).
    Mb,
    /// IDEC: read the macroblock address increment after a macroblock.
    Mba,
    /// Look for a start code at the end of IDEC/BDEC.
    End,
    /// Load IPU_TOP and finish.
    Top,
}

/// Decoder state that a unit may change (restored when it runs dry).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Dec {
    phase: Phase,
    /// CSC/PACK: macroblocks done.
    mb_index: u32,
    dc: [i32; 3],
    qs: i32,
    ecd: bool,
    scd: bool,
    /// coded_block_pattern of the macroblock being decoded / last latched.
    cbp: u32,
    cbp_reg: u32,
    data: u32,
    top: u32,
}

/// The decoder: bitstream input, output FIFO, command state, tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Core {
    pub bits: BitIn,
    /// Output FIFO, oldest first. A macroblock is queued whole; up to 8
    /// qwords are visible as OFC and the command waits while more than 8
    /// are queued.
    pub out: VecDeque<[u8; 16]>,
    /// IPU_CTRL writable bits (IDP, AS, IVF, QST, MP1, PCT).
    ctrl: u32,
    pub busy: bool,
    cmd: u32,
    dec: Dec,
    /// Quantiser matrices in natural order (SETIQ loads zigzag order).
    pub iq: [u8; 64],
    pub niq: [u8; 64],
    pub vqclut: [u16; 16],
    pub th0: u32,
    pub th1: u32,
    /// Command ended (INTC cause 8 to raise).
    pub irq: bool,
}

impl Default for Core {
    fn default() -> Self {
        Core {
            bits: BitIn::default(),
            out: VecDeque::new(),
            ctrl: 0,
            busy: false,
            cmd: 0,
            dec: Dec::default(),
            iq: [0; 64],
            niq: [0; 64],
            vqclut: [0; 16],
            th0: 0,
            th1: 0,
            irq: false,
        }
    }
}

fn qwords(bytes: &[u8]) -> Vec<[u8; 16]> {
    bytes
        .chunks(16)
        .map(|c| c.try_into().expect("whole qwords"))
        .collect()
}

impl Core {
    fn code(&self) -> u32 {
        self.cmd >> 28
    }

    fn params(&self) -> Params {
        Params {
            mpeg1: self.ctrl & 1 << 23 != 0,
            ivf: self.ctrl & 1 << 21 != 0,
            alt_scan: self.ctrl & 1 << 20 != 0,
            idp: (self.ctrl >> 16) & 3,
            q_scale_type: self.ctrl & 1 << 22 != 0,
        }
    }

    fn dc_reset(&mut self) {
        self.dec.dc = [128 << self.params().idp; 3];
    }

    /// IPU_CTRL as read.
    pub fn ctrl_value(&self) -> u32 {
        let d = &self.dec;
        (self.bits.fifo.len().min(FIFO_QW) as u32)
            | (self.out.len().min(FIFO_QW) as u32) << 4
            | (d.cbp_reg & 0x3F) << 8
            | (d.ecd as u32) << 14
            | (d.scd as u32) << 15
            | self.ctrl
            | (self.busy as u32) << 31
    }

    /// IPU_BP as read.
    pub fn bp_value(&self) -> u32 {
        (self.bits.bp & 0x7F) | (self.bits.fifo.len().min(FIFO_QW) as u32) << 8 | self.bits.fp << 16
    }

    fn data_cmd(&self) -> bool {
        matches!(self.code(), CMD_VDEC | CMD_FDEC)
    }

    /// IPU_CMD as read (64 bits).
    fn cmd_value(&mut self, feed: &mut dyn Feed) -> u64 {
        if !self.data_cmd() {
            if let Some(v) = self.bits.peek(32, feed) {
                self.dec.data = v;
            }
        }
        let busy = self.busy && self.data_cmd();
        self.dec.data as u64 | (busy as u64) << 63
    }

    /// IPU_TOP as read (64 bits).
    fn top_value(&mut self, feed: &mut dyn Feed) -> u64 {
        let decoding = self.busy && matches!(self.code(), CMD_IDEC..=CMD_FDEC);
        if !decoding {
            if let Some(v) = self.bits.peek(32, feed) {
                self.dec.top = v;
                return v as u64;
            }
        }
        self.dec.top as u64 | 1 << 63
    }

    /// IPU_CTRL write.
    fn write_ctrl(&mut self, v: u32) {
        self.ctrl = v & CTRL_WRITE_MASK & !CTRL_RST;
        if (self.ctrl >> 16) & 3 == 3 {
            self.ctrl = self.ctrl & !(3 << 16) | 1 << 16; // as PCSX2: 9 bits
        }
        if v & CTRL_RST != 0 {
            self.reset();
        }
    }

    /// IPU_CTRL.RST: FIFOs, bit pointer, thresholds, flags and the running
    /// command are cleared; the picture parameters stay.
    pub fn reset(&mut self) {
        self.bits.clear(0);
        self.out.clear();
        self.th0 = 0;
        self.th1 = 0;
        self.busy = false;
        self.cmd = 0;
        self.dec = Dec::default();
        self.dc_reset();
        self.irq = true;
    }

    /// IPU_CMD write: starts a command (a running one is abandoned).
    fn write_cmd(&mut self, v: u32) {
        self.cmd = v;
        self.dec.ecd = false;
        self.dec.scd = false;
        self.dec.phase = Phase::Start;
        self.dec.mb_index = 0;
        match v >> 28 {
            CMD_BCLR => {
                self.bits.clear(v & 0x7F);
                self.busy = false;
                self.irq = true;
            }
            CMD_SETTH => {
                self.th0 = v & 0x1FF;
                self.th1 = (v >> 16) & 0x1FF;
                self.busy = false;
                self.irq = true;
            }
            CMD_IDEC..=CMD_PACK => {
                if v >> 28 == CMD_IDEC {
                    self.ctrl = self.ctrl & !(7 << 24) | 1 << 24; // PCT = I
                }
                self.busy = true;
            }
            _ => {
                // Codes 10..15 are not commands: nothing happens.
                self.busy = false;
            }
        }
    }

    /// Runs one unit of the current command. `true` = a unit completed
    /// (progress); `false` = it needs more input (everything undone).
    fn attempt(&mut self, feed: &mut dyn Feed) -> bool {
        let saved = self.dec.clone();
        self.bits.checkpoint();
        match self.unit(feed) {
            Some(out) => {
                self.bits.commit();
                self.out.extend(out);
                true
            }
            None => {
                self.bits.rollback();
                self.dec = saved;
                false
            }
        }
    }

    fn finish(&mut self) {
        self.busy = false;
        self.irq = true;
    }

    /// Skips the command's FB bits (bits 0..5).
    fn skip_fb(&mut self, feed: &mut dyn Feed) -> Option<()> {
        self.bits.skip(self.cmd & 0x3F, feed)
    }

    fn unit(&mut self, feed: &mut dyn Feed) -> Option<Vec<[u8; 16]>> {
        let v = self.cmd;
        match self.code() {
            CMD_VDEC => {
                self.skip_fb(feed)?;
                self.dec.data = self.vdec((v >> 26) & 3, feed)?;
                self.dec.ecd = self.dec.data == 0;
                self.dec.top = self.bits.peek(32, feed)?;
                self.finish();
            }
            CMD_FDEC => {
                self.skip_fb(feed)?;
                self.dec.data = self.bits.peek(32, feed)?;
                self.dec.top = self.dec.data;
                self.finish();
            }
            CMD_SETIQ => {
                self.skip_fb(feed)?;
                let mut m = [0u8; 64];
                for &j in &mpeg::SCAN_ZIGZAG {
                    m[j as usize] = self.bits.get(8, feed)? as u8;
                }
                if v & 1 << 27 != 0 {
                    self.niq = m;
                } else {
                    self.iq = m;
                }
                self.finish();
            }
            CMD_SETVQ => {
                for k in 0..16 {
                    let lo = self.bits.get(8, feed)?;
                    let hi = self.bits.get(8, feed)?;
                    self.vqclut[k] = (lo | hi << 8) as u16;
                }
                self.finish();
            }
            CMD_CSC | CMD_PACK => return self.convert(feed),
            CMD_IDEC => return self.idec(feed),
            CMD_BDEC => return self.bdec(feed),
            _ => self.finish(),
        }
        Some(Vec::new())
    }

    /// VDEC: one VLC of table `tbl` (0 macroblock_address_increment, 1
    /// macroblock_type, 2 motion_code, 3 dmvector); result = value (low 16
    /// bits) | code length << 16, 0 = invalid.
    fn vdec(&mut self, tbl: u32, feed: &mut dyn Feed) -> Option<u32> {
        let b = &mut self.bits;
        Some(match tbl {
            0 => match vlc::mba_code(b, feed)? {
                vlc::Mba::Inc(m, l) => {
                    b.skip(l as u32, feed)?;
                    (m as u32 + 1) | (l as u32) << 16
                }
                vlc::Mba::Escape => {
                    b.skip(11, feed)?;
                    0xB_0023
                }
                vlc::Mba::Stuffing if self.ctrl & 1 << 23 != 0 => {
                    b.skip(11, feed)?;
                    0xB_0022
                }
                _ => 0,
            },
            1 => {
                // Frame pictures with frame prediction (VDEC knows no more).
                let pct = match (self.ctrl >> 24) & 7 {
                    0 => 1,
                    p => p,
                };
                if pct == 4 {
                    // D picture: one bit, '1' = intra.
                    return Some(if b.get(1, feed)? == 1 {
                        vlc::MB_INTRA | 1 << 16
                    } else {
                        0
                    });
                }
                let (m, l) = vlc::mb_type_code(b, feed, pct)?;
                if m == 0 {
                    return Some(0);
                }
                b.skip(l, feed)?;
                let mut m = m;
                if pct == 3 || m & vlc::MB_MOTION_FORWARD != 0 {
                    m |= vlc::MC_FRAME;
                }
                m | l << 16
            }
            2 => {
                let (d, l) = vlc::motion_code(b, feed)?;
                (d as u32 & 0xFFFF) | l << 16
            }
            _ => {
                let (d, l) = vlc::dmv_code(b, feed)?;
                (d as u32 & 0xFFFF) | l << 16
            }
        })
    }

    /// CSC / PACK: one macroblock per unit, MBC (bits 0..10) of them.
    fn convert(&mut self, feed: &mut dyn Feed) -> Option<Vec<[u8; 16]>> {
        let v = self.cmd;
        let (dte, ofm) = (v & 1 << 26 != 0, v & 1 << 27 != 0);
        if self.dec.mb_index >= v & 0x7FF {
            self.finish();
            return Some(Vec::new());
        }
        let csc = self.code() == CMD_CSC;
        let n = if csc { 384 } else { 1024 };
        let mut bytes = vec![0u8; n];
        for x in bytes.iter_mut() {
            *x = self.bits.get(8, feed)? as u8;
        }
        self.dec.mb_index += 1;
        let rgb: color::Rgb32 = if csc {
            let mut mb = Mb8::default();
            mb.y.copy_from_slice(&bytes[..256]);
            mb.cb.copy_from_slice(&bytes[256..320]);
            mb.cr.copy_from_slice(&bytes[320..]);
            let rgb = color::csc(&mb, self.th0, self.th1, false);
            if !ofm {
                return Some(qwords(rgb.as_flattened()));
            }
            rgb
        } else {
            std::array::from_fn(|i| bytes[4 * i..4 * i + 4].try_into().unwrap())
        };
        let p16 = color::rgb16(&rgb, dte);
        if csc || ofm {
            let b: Vec<u8> = p16.iter().flat_map(|h| h.to_le_bytes()).collect();
            Some(qwords(&b))
        } else {
            Some(qwords(&color::vq(&p16, &self.vqclut)))
        }
    }

    /// The start-code check after IDEC/BDEC: when the next 8 bits are 0,
    /// align and skip zero bytes; 0x000001 sets SCD, anything else ECD.
    fn start_code(&mut self, feed: &mut dyn Feed) -> Option<()> {
        if self.bits.peek(8, feed)? != 0 {
            return Some(());
        }
        self.bits.align(feed)?;
        loop {
            match self.bits.peek(24, feed)? {
                0 => self.bits.skip(8, feed)?,
                1 => {
                    self.dec.scd = true;
                    return Some(());
                }
                _ => {
                    self.dec.ecd = true;
                    return Some(());
                }
            }
        }
    }

    /// The last unit of IDEC/BDEC/…: IPU_TOP = next 32 bits, done.
    fn load_top(&mut self, feed: &mut dyn Feed) -> Option<Vec<[u8; 16]>> {
        self.dec.top = self.bits.peek(32, feed)?;
        self.finish();
        Some(Vec::new())
    }

    /// IDEC: decodes a slice of intra macroblocks to RGB32 / RGB16 (options:
    /// FB 0..5, QSC 16..20, DTD 24, SGN 25, DTE 26, OFM 27).
    fn idec(&mut self, feed: &mut dyn Feed) -> Option<Vec<[u8; 16]>> {
        let v = self.cmd;
        let p = self.params();
        match self.dec.phase {
            Phase::Start => {
                self.skip_fb(feed)?;
                self.dc_reset();
                self.dec.top = 0;
                // UNVERIFIED: PCSX2 uses the raw QSC until a macroblock
                // carries a quantiser_scale_code; the code is mapped here.
                self.dec.qs = mpeg::qscale(v >> 16, p.q_scale_type);
                self.dec.phase = Phase::Mb;
                Some(Vec::new())
            }
            Phase::Mb => {
                let (modes, len) = vlc::mb_type_code(&mut self.bits, feed, 1)?;
                if modes == 0 {
                    // Invalid macroblock_type: ECD, no start-code search.
                    self.dec.ecd = true;
                    self.dec.scd = false;
                    self.dec.cbp_reg = self.dec.cbp;
                    self.dec.phase = Phase::Top;
                    return Some(Vec::new());
                }
                self.bits.skip(len, feed)?;
                if modes & vlc::MB_QUANT != 0 {
                    self.dec.qs = mpeg::qscale(self.bits.get(5, feed)?, p.q_scale_type);
                }
                let interlaced = v & 1 << 24 != 0 && self.bits.get(1, feed)? == 1;
                self.dec.cbp = 0x3F;
                let mb = mpeg::intra_mb(
                    &mut self.bits,
                    feed,
                    &p,
                    &self.iq,
                    self.dec.qs,
                    &mut self.dec.dc,
                    interlaced,
                )?;
                let rgb = color::csc(&mb, self.th0, self.th1, v & 1 << 25 != 0);
                self.dec.phase = Phase::Mba;
                if v & 1 << 27 == 0 {
                    Some(qwords(rgb.as_flattened()))
                } else {
                    let p16 = color::rgb16(&rgb, v & 1 << 26 != 0);
                    let b: Vec<u8> = p16.iter().flat_map(|h| h.to_le_bytes()).collect();
                    Some(qwords(&b))
                }
            }
            Phase::Mba => {
                let mut skipped = 0u32;
                loop {
                    match vlc::mba_code(&mut self.bits, feed)? {
                        vlc::Mba::Inc(m, l) => {
                            self.bits.skip(l as u32, feed)?;
                            skipped += m as u32;
                            break;
                        }
                        vlc::Mba::Escape => {
                            self.bits.skip(11, feed)?;
                            skipped += 33;
                        }
                        vlc::Mba::Stuffing => self.bits.skip(11, feed)?,
                        vlc::Mba::Invalid => {
                            // End of the slice.
                            self.dec.scd = false;
                            self.dec.cbp_reg = self.dec.cbp;
                            self.dec.phase = Phase::End;
                            return Some(Vec::new());
                        }
                    }
                }
                if skipped != 0 {
                    self.dc_reset(); // skipped macroblocks reset the DC predictors
                }
                self.bits.peek(16, feed)?;
                self.dec.phase = Phase::Mb;
                Some(Vec::new())
            }
            Phase::End => {
                self.start_code(feed)?;
                self.dec.phase = Phase::Top;
                Some(Vec::new())
            }
            Phase::Top => self.load_top(feed),
        }
    }

    /// BDEC: decodes one macroblock to 16-bit YCbCr samples / residuals
    /// (options: FB 0..5, QSC 16..20, DT 25, DCR 26, MBI 27).
    fn bdec(&mut self, feed: &mut dyn Feed) -> Option<Vec<[u8; 16]>> {
        let v = self.cmd;
        let p = self.params();
        match self.dec.phase {
            Phase::Start => {
                if v & 1 << 26 != 0 {
                    self.dc_reset();
                }
                self.dec.top = 0;
                self.skip_fb(feed)?;
                self.dec.qs = mpeg::qscale(v >> 16, p.q_scale_type);
                self.dec.phase = Phase::Mb;
                Some(Vec::new())
            }
            Phase::Mb => {
                let interlaced = v & 1 << 25 != 0;
                let samples: [i16; 384] = if v & 1 << 27 != 0 {
                    self.dec.cbp = 0x3F;
                    let mb = mpeg::intra_mb(
                        &mut self.bits,
                        feed,
                        &p,
                        &self.iq,
                        self.dec.qs,
                        &mut self.dec.dc,
                        interlaced,
                    )?;
                    let mut s = [0i16; 384];
                    for (d, &x) in s.iter_mut().zip(mb.y.iter().chain(&mb.cb).chain(&mb.cr)) {
                        *d = x as i16;
                    }
                    s
                } else {
                    let (cbp, _) = vlc::cbp_code(&mut self.bits, feed)?;
                    self.dec.cbp = cbp;
                    mpeg::non_intra_mb(
                        &mut self.bits,
                        feed,
                        &p,
                        &self.niq,
                        self.dec.qs,
                        cbp,
                        interlaced,
                    )?
                };
                self.dec.scd = false;
                self.dec.cbp_reg = self.dec.cbp;
                self.dec.phase = Phase::End;
                let b: Vec<u8> = samples.iter().flat_map(|h| h.to_le_bytes()).collect();
                Some(qwords(&b))
            }
            Phase::End | Phase::Mba => {
                self.start_code(feed)?;
                self.dec.phase = Phase::Top;
                Some(Vec::new())
            }
            Phase::Top => self.load_top(feed),
        }
    }
}

/// The IPU with its two DMA channels and the FIFO windows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ipu {
    pub core: Core,
    /// [channel 3 fromIPU, channel 4 toIPU].
    pub ch: [Chan; 2],
    in_stage: [u8; 16],
    out_stage: [u8; 16],
}

impl Ipu {
    /// Runs everything that can run now: channel 4 fills the input FIFO,
    /// the command decodes while the output FIFO has room, channel 3 drains
    /// the output into memory.
    fn pump(&mut self, mem: &mut Mem) {
        loop {
            let mut progress = false;
            {
                let mut feed = ToIpu {
                    ch: &mut self.ch[1],
                    mem,
                };
                while self.core.bits.fifo.len() < FIFO_QW {
                    match feed.next() {
                        Some(q) => {
                            self.core.bits.fifo.push_back(q);
                            progress = true;
                        }
                        None => break,
                    }
                }
                if self.core.busy && self.core.out.len() <= FIFO_QW {
                    progress |= self.core.attempt(&mut feed);
                }
            }
            let c = &mut self.ch[0];
            while c.active && c.qwc > 0 {
                let Some(q) = self.core.out.pop_front() else {
                    break;
                };
                mem.write(c.madr, &q);
                c.madr = c.madr.wrapping_add(16);
                c.qwc -= 1;
                c.moved += 1;
                c.dirty = true;
                progress = true;
                if c.qwc == 0 {
                    c.finish();
                }
            }
            if !progress {
                break;
            }
        }
    }

    /// A DMA channel register block changed: `ch` 0 = channel 3, 1 =
    /// channel 4; `regs` = (CHCR, MADR, QWC, TADR) as now stored.
    pub fn dma_chcr(&mut self, ch: usize, regs: [u32; 4], ram: &mut [u8], spr: &mut [u8]) {
        let [chcr, madr, qwc, tadr] = regs;
        let c = &mut self.ch[ch];
        if chcr & CHCR_STR == 0 {
            // Suspended (or never started): the registers keep the state.
            c.active = false;
            c.chcr = chcr;
            return;
        }
        let qwc = qwc & 0xFFFF;
        *c = Chan {
            chcr,
            madr,
            qwc,
            tadr,
            active: true,
            ..std::mem::take(c)
        };
        c.asr.clear();
        let id = (chcr >> 28) & 7;
        c.ended = !c.chain()
            || (qwc > 0 && (id == 0 || id == 7 || (chcr >> 31 == 1 && chcr & CHCR_TIE != 0)));
        if ch == 0 && qwc == 0 {
            c.finish();
        }
        self.pump(&mut Mem { ram, spr });
    }

    /// Register read (`a` inside the 0x40-byte window, `n` ≤ 8 bytes).
    pub fn read_reg(&mut self, a: u32, n: u32, ram: &mut [u8], spr: &mut [u8]) -> u64 {
        let mem = Mem { ram, spr };
        let off = a & (IPU_REGS_LEN - 1);
        let mut feed = ToIpu {
            ch: &mut self.ch[1],
            mem: &mem,
        };
        let v: u64 = match off & !0xF {
            0x00 => self.core.cmd_value(&mut feed),
            0x10 => self.core.ctrl_value() as u64,
            0x20 => self.core.bp_value() as u64,
            _ => self.core.top_value(&mut feed),
        };
        let mut mem = mem;
        self.pump(&mut mem);
        let sh = 8 * (off & 0xF);
        if sh >= 64 {
            return 0;
        }
        (v >> sh) & (u64::MAX >> (64 - 8 * n.min(8)))
    }

    /// Register write: IPU_CMD starts a command, IPU_CTRL sets parameters /
    /// resets; IPU_BP and IPU_TOP are read-only.
    pub fn write_reg(&mut self, a: u32, n: u32, v: u64, ram: &mut [u8], spr: &mut [u8]) {
        let off = a & (IPU_REGS_LEN - 1);
        if n < 4 {
            return;
        }
        match off {
            0x00 => self.core.write_cmd(v as u32),
            0x10 => self.core.write_ctrl(v as u32),
            _ => return,
        }
        self.pump(&mut Mem { ram, spr });
    }

    /// Store to the input FIFO window (an SQ arrives as two 8-byte halves;
    /// the qword enters the FIFO with its last byte).
    pub fn fifo_write(&mut self, off: u32, n: u32, v: u64, ram: &mut [u8], spr: &mut [u8]) {
        let off = (off & 0xF) as usize;
        for i in 0..(n as usize).min(16 - off) {
            self.in_stage[off + i] = (v >> (8 * i)) as u8;
        }
        if off + n as usize >= 16 {
            self.core
                .bits
                .fifo
                .push_back(std::mem::take(&mut self.in_stage));
            self.pump(&mut Mem { ram, spr });
        }
    }

    /// Load from the output FIFO window: a load at offset 0 takes the next
    /// qword (zeros when empty), the other offsets read the rest of it.
    pub fn fifo_read(&mut self, off: u32, n: u32, ram: &mut [u8], spr: &mut [u8]) -> u64 {
        let off = off & 0xF;
        if off == 0 {
            self.out_stage = self.core.out.pop_front().unwrap_or_default();
            self.pump(&mut Mem { ram, spr });
        }
        (0..n.min(16 - off)).fold(0u64, |acc, i| {
            acc | (self.out_stage[(off + i) as usize] as u64) << (8 * i)
        })
    }
}
