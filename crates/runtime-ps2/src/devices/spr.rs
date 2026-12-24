// SPDX-License-Identifier: GPL-3.0-or-later
//! Scratchpad DMA: channel 8 (fromSPR, scratchpad -> RAM) and channel 9
//! (toSPR, RAM -> scratchpad). Behaviour derived from the real-PS2 outputs of
//! ps2autotests `dma/spr/*` (DECISIONS D93):
//!
//! * SADR (channel base + 0x80) keeps only bits 4..=13 (16-byte aligned,
//!   16 KiB); it advances by the bytes moved and wraps inside the scratchpad.
//! * MADR bit 31 is not stored on these channels (reads back 0); the
//!   address is always RAM.
//! * Interleave mode (CHCR.MOD = 2): TQWC qwords are moved, then SQWC qwords
//!   of RAM are skipped — the skip applies to the RAM side only, the
//!   scratchpad side stays contiguous. The skip also follows the last block.
//!   D_SQWC holds two 8-bit fields (SQWC bits 0..7, TQWC bits 16..23).
//! * toSPR chain mode follows source-chain tags in RAM; the tag address
//!   advances past the tag (REFE included).
//! * fromSPR chain mode is a destination chain (D119; behaviour as
//!   documented by PCSX2's SPR DMA, GPL-3.0-or-later, facts only): tags sit
//!   in the scratchpad before their data and name the RAM destination.

use super::*;

pub const DMA_FROM_SPR: usize = 8;
pub const DMA_TO_SPR: usize = 9;
/// Offset of the SADR register inside a channel block.
pub const SADR_OFF: u32 = 0x80;
/// D_SQWC (0x1000_E030): SQWC bits 0..=7, TQWC bits 16..=23.
pub const D_SQWC: u32 = 0x1000_E030;
const SADR_MASK: u32 = 0x3FF0;
pub const SQWC_MASK: u32 = 0x00FF_00FF;

/// Whether `ch` is a scratchpad DMA channel.
pub fn is_spr(ch: usize) -> bool {
    ch == DMA_FROM_SPR || ch == DMA_TO_SPR
}

/// Value actually stored when the EE writes register `off` of channel `ch`.
pub fn filter_write(ch: usize, off: u32, v: u32) -> u32 {
    if !is_spr(ch) {
        return v;
    }
    match off {
        0x10 => v & 0x7FFF_FFFF,
        SADR_OFF => v & SADR_MASK,
        _ => v,
    }
}

impl Devices {
    /// Moves `qwc` qwords between RAM at `madr` and the scratchpad at `sadr`.
    fn spr_move(&mut self, mem: &mut [u8], to_spr: bool, madr: u32, sadr: u32, qwc: u32) {
        for i in 0..qwc {
            let m = madr.wrapping_add(16 * i) as usize;
            let s = (sadr.wrapping_add(16 * i) & (SCRATCHPAD_SIZE - 1) & !0xF) as usize;
            let m = m & (mem.len() - 1) & !0xF;
            if to_spr {
                self.scratchpad[s..s + 16].copy_from_slice(&mem[m..m + 16]);
            } else {
                mem[m..m + 16].copy_from_slice(&self.scratchpad[s..s + 16]);
            }
        }
    }

    /// Runs a started scratchpad DMA to completion.
    pub(super) fn run_spr_dma(&mut self, ch: usize, mem: &mut [u8]) {
        let base = DMA_CHANNELS[ch];
        let to_spr = ch == DMA_TO_SPR;
        let mut chcr = self.reg(base, 4) as u32;
        let mut madr = self.reg(base + 0x10, 4) as u32;
        let mut qwc = self.reg(base + 0x20, 4) as u32 & 0xFFFF;
        let mut tadr = self.reg(base + 0x30, 4) as u32;
        let mut sadr = self.reg(base + SADR_OFF, 4) as u32 & SADR_MASK;
        match (chcr >> 2) & 3 {
            // fromSPR chain = destination chain (D119): the tags are in the
            // scratchpad, each followed by its data; the tag's ADDR is the
            // RAM destination. CNTS (0) and CNT (1) go on, END (7) ends;
            // a QWC left in the channel is moved first.
            1 if !to_spr => {
                let mut end = qwc > 0 && (chcr >> 28) & 7 == 7;
                if qwc > 0 {
                    self.spr_move(mem, false, madr, sadr, qwc);
                    sadr = sadr.wrapping_add(16 * qwc) & SADR_MASK;
                    madr = madr.wrapping_add(16 * qwc);
                    qwc = 0;
                }
                for _ in 0..MAX_TAGS {
                    if end {
                        break;
                    }
                    let s = (sadr & (SCRATCHPAD_SIZE - 1)) as usize;
                    let t = u64::from_le_bytes(self.scratchpad[s..s + 8].try_into().unwrap());
                    let (n, id, irq) = ((t & 0xFFFF) as u32, (t >> 28) & 7, (t >> 31) & 1 == 1);
                    chcr = chcr & 0xFFFF | (t as u32 & 0xFFFF_0000);
                    sadr = sadr.wrapping_add(16) & SADR_MASK;
                    madr = (t >> 32) as u32 & 0x7FFF_FFFF;
                    self.spr_move(mem, false, madr, sadr, n);
                    sadr = sadr.wrapping_add(16 * n) & SADR_MASK;
                    madr = madr.wrapping_add(16 * n);
                    end = id == 7 || (irq && chcr & CHCR_TIE != 0);
                }
            }
            1 => {
                let mut asr: Vec<u32> = Vec::new();
                for _ in 0..MAX_TAGS {
                    let q = self.dma_qword(mem, tadr);
                    let t = u64::from_le_bytes(q[..8].try_into().unwrap());
                    let (n, id, irq) = ((t & 0xFFFF) as u32, (t >> 28) & 7, (t >> 31) & 1 == 1);
                    let addr = (t >> 32) as u32 & 0x7FFF_FFFF;
                    chcr = chcr & 0xFFFF | (t as u32 & 0xFFFF_0000);
                    let after = tadr.wrapping_add(16);
                    let past = after.wrapping_add(16 * n);
                    let (data, next, end) = match id {
                        0 => (addr, after, true),
                        1 => (after, past, false),
                        2 => (after, addr, false),
                        3 | 4 => (addr, after, false),
                        5 => {
                            if asr.len() < 2 {
                                asr.push(past);
                            }
                            (after, addr, false)
                        }
                        6 => match asr.pop() {
                            Some(r) => (after, r, false),
                            None => (after, tadr, true),
                        },
                        _ => (after, tadr, true),
                    };
                    self.spr_move(mem, to_spr, data, sadr, n);
                    sadr = sadr.wrapping_add(16 * n) & SADR_MASK;
                    madr = data.wrapping_add(16 * n);
                    qwc = 0;
                    tadr = next;
                    if end || (irq && chcr & CHCR_TIE != 0) {
                        break;
                    }
                }
            }
            2 => {
                let sq = self.reg(D_SQWC, 4) as u32;
                let (skip, tq) = (sq & 0xFF, (sq >> 16) & 0xFF);
                if tq == 0 {
                    // Hangs on hardware; treat as a plain transfer.
                    self.spr_move(mem, to_spr, madr, sadr, qwc);
                    madr = madr.wrapping_add(16 * qwc);
                    sadr = sadr.wrapping_add(16 * qwc) & SADR_MASK;
                    qwc = 0;
                }
                while qwc > 0 {
                    let n = qwc.min(tq);
                    self.spr_move(mem, to_spr, madr, sadr, n);
                    sadr = sadr.wrapping_add(16 * n) & SADR_MASK;
                    madr = madr.wrapping_add(16 * (n + skip));
                    qwc -= n;
                }
            }
            _ => {
                self.spr_move(mem, to_spr, madr, sadr, qwc);
                madr = madr.wrapping_add(16 * qwc);
                sadr = sadr.wrapping_add(16 * qwc) & SADR_MASK;
                qwc = 0;
            }
        }
        self.set_reg(base + 0x10, 4, madr as u64);
        self.set_reg(base + 0x20, 4, qwc as u64);
        self.set_reg(base + 0x30, 4, tadr as u64);
        self.set_reg(base + SADR_OFF, 4, sadr as u64);
        self.set_reg(base, 4, (chcr & !CHCR_STR) as u64);
        let stat = self.reg(D_STAT, 4) as u32;
        self.set_reg(D_STAT, 4, (stat | 1 << ch) as u64);
        self.dma_irq |= 1 << ch;
        self.dma_transfers[ch] += 1;
    }
}
