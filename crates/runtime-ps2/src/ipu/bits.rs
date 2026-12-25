// SPDX-License-Identifier: GPL-3.0-or-later
//! IPU bitstream input (D125): the 8-qword input FIFO and the 2-qword
//! internal buffer the decoder reads from, with the bit pointer BP and the
//! buffer fill FP shown in IPU_BP. The buffer model (fill on demand, drop the
//! first qword once BP passes 128 and refill it from the FIFO) follows
//! PCSX2's `tIPU_BP` (`pcsx2/IPU/IPU.h`, GPL-3.0-or-later), re-implemented.
//!
//! Bits are read most significant first, byte by byte in memory order (the
//! MPEG bitstream order). The decoder works in atomic units: a unit starts
//! with [`BitIn::checkpoint`] and either ends with [`BitIn::commit`] or, when
//! the input runs dry, with [`BitIn::rollback`], which puts every qword taken
//! from the FIFO back so the unit can be retried once more data arrives.

use std::collections::VecDeque;

/// Input FIFO capacity in qwords (IPU_CTRL.IFC is 4 bits, 0..=8).
pub const FIFO_QW: usize = 8;

/// Where the FIFO gets more data from while the decoder reads: the toIPU
/// DMA channel (`None` = no more data now).
pub trait Feed {
    fn next(&mut self) -> Option<[u8; 16]>;
}

/// No DMA source.
pub struct NoFeed;

impl Feed for NoFeed {
    fn next(&mut self) -> Option<[u8; 16]> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Saved {
    buf: [[u8; 16]; 2],
    fp: u32,
    bp: u32,
    popped: Vec<[u8; 16]>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BitIn {
    /// Input FIFO, oldest first. Normally at most [`FIFO_QW`]; a rollback
    /// can leave more for a moment (the qwords the unit had taken).
    pub fifo: VecDeque<[u8; 16]>,
    buf: [[u8; 16]; 2],
    /// Qwords valid in `buf` (0..=2).
    pub fp: u32,
    /// Bit position in `buf` (0..=127 between units).
    pub bp: u32,
    saved: Option<Saved>,
}

impl BitIn {
    /// BCLR: empty FIFO and buffer, bit pointer `bp`.
    pub fn clear(&mut self, bp: u32) {
        *self = BitIn {
            bp: bp & 0x7F,
            ..Default::default()
        };
    }

    fn pop(&mut self, feed: &mut dyn Feed) -> Option<[u8; 16]> {
        let q = self.fifo.pop_front().or_else(|| feed.next())?;
        if let Some(s) = &mut self.saved {
            s.popped.push(q);
        }
        // The DMA keeps the FIFO full behind the decoder.
        while self.fifo.len() < FIFO_QW {
            match feed.next() {
                Some(n) => self.fifo.push_back(n),
                None => break,
            }
        }
        Some(q)
    }

    /// Makes `bits` bits past BP available in the buffer.
    pub fn fill(&mut self, bits: u32, feed: &mut dyn Feed) -> bool {
        while self.fp * 128 < self.bp + bits {
            match self.pop(feed) {
                Some(q) => {
                    self.buf[self.fp as usize] = q;
                    self.fp += 1;
                }
                None => return false,
            }
        }
        true
    }

    /// The next `n` (1..=32) bits without consuming them.
    pub fn peek(&mut self, n: u32, feed: &mut dyn Feed) -> Option<u32> {
        debug_assert!((1..=32).contains(&n));
        if !self.fill(n, feed) {
            return None;
        }
        let mut v: u64 = 0;
        let first = self.bp / 8;
        for i in 0..5 {
            let k = (first + i) as usize;
            let b = if k < 32 { self.buf[k / 16][k % 16] } else { 0 };
            v = v << 8 | b as u64;
        }
        let sh = 40 - (self.bp % 8) - n;
        Some(((v >> sh) & ((1u64 << n) - 1)) as u32)
    }

    /// Consumes `n` bits (any count; the data must be there).
    pub fn skip(&mut self, mut n: u32, feed: &mut dyn Feed) -> Option<()> {
        while n > 0 {
            let step = n.min(64);
            if !self.fill(step, feed) {
                return None;
            }
            self.advance(step, feed);
            n -= step;
        }
        Some(())
    }

    /// Reads and consumes `n` (1..=32) bits.
    pub fn get(&mut self, n: u32, feed: &mut dyn Feed) -> Option<u32> {
        let v = self.peek(n, feed)?;
        self.advance(n, feed);
        Some(v)
    }

    /// Moves BP forward over bits already in the buffer. Passing the first
    /// qword drops it: the second moves up, or a new one comes from the FIFO.
    fn advance(&mut self, n: u32, feed: &mut dyn Feed) {
        self.bp += n;
        if self.bp >= 128 {
            self.bp -= 128;
            if self.fp == 2 {
                self.buf[0] = self.buf[1];
                self.fp = 1;
            } else {
                self.fp = 0;
                if let Some(q) = self.pop(feed) {
                    self.buf[0] = q;
                    self.fp = 1;
                }
            }
        }
    }

    /// Rounds BP up to a byte boundary.
    pub fn align(&mut self, feed: &mut dyn Feed) -> Option<()> {
        let pad = (8 - self.bp % 8) % 8;
        self.skip(pad, feed)
    }

    /// Bits available without new data (buffer rest + FIFO).
    pub fn available(&self) -> u32 {
        (self.fp * 128).saturating_sub(self.bp) + 128 * self.fifo.len() as u32
    }

    pub fn checkpoint(&mut self) {
        self.saved = Some(Saved {
            buf: self.buf,
            fp: self.fp,
            bp: self.bp,
            popped: Vec::new(),
        });
    }

    pub fn commit(&mut self) {
        self.saved = None;
    }

    /// Undoes everything since [`BitIn::checkpoint`].
    pub fn rollback(&mut self) {
        if let Some(s) = self.saved.take() {
            for q in s.popped.into_iter().rev() {
                self.fifo.push_front(q);
            }
            self.buf = s.buf;
            self.fp = s.fp;
            self.bp = s.bp;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(bytes: &[u8]) -> BitIn {
        let mut b = BitIn::default();
        for c in bytes.chunks(16) {
            let mut q = [0u8; 16];
            q[..c.len()].copy_from_slice(c);
            b.fifo.push_back(q);
        }
        b
    }

    #[test]
    fn msb_first_across_bytes_and_qwords() {
        let mut data = [0u8; 32];
        data[0] = 0b1010_0000;
        data[15] = 0x01;
        data[16] = 0x80;
        let mut b = with(&data);
        let f = &mut NoFeed;
        assert_eq!(b.get(3, f), Some(0b101));
        assert_eq!(b.peek(5, f), Some(0));
        b.skip(124, f).unwrap();
        assert_eq!(b.bp, 127);
        // bits 127..=128: last bit of byte 15 and first of byte 16
        assert_eq!(b.peek(2, f), Some(0b11));
        assert_eq!(b.fp, 2, "peek across the qword fills the second slot");
        b.skip(1, f).unwrap();
        assert_eq!((b.bp, b.fp), (0, 1), "first qword dropped");
        assert_eq!(b.peek(1, f), Some(1));
    }

    #[test]
    fn running_dry_and_rollback_restore_everything() {
        let mut b = with(&[0xFF; 16]);
        let f = &mut NoFeed;
        b.checkpoint();
        assert_eq!(b.get(32, f), Some(0xFFFF_FFFF));
        assert_eq!(b.fifo.len(), 0);
        assert_eq!(b.skip(100, f), None);
        b.rollback();
        assert_eq!((b.bp, b.fp, b.fifo.len()), (0, 0, 1));
        assert_eq!(b.get(8, f), Some(0xFF));
    }

    #[test]
    fn clear_sets_bit_pointer() {
        let mut b = with(&[0x0F; 16]);
        b.clear(0x84);
        assert_eq!((b.bp, b.fp, b.fifo.len()), (4, 0, 0));
    }
}
