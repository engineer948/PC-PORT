// SPDX-License-Identifier: GPL-3.0-or-later
//! The IPU on the EE bus (D125): its registers (0x1000_2000), the FIFO
//! windows (0x1000_7000 out / 0x1000_7010 in) and DMA channels 3 (fromIPU)
//! and 4 (toIPU). The device itself is [`crate::ipu::Ipu`]; this file moves
//! its channel state into the DMA registers, D_STAT and the INTC.

use super::*;
use crate::ipu::{
    DMA_FROM_IPU, DMA_TO_IPU, INTC_IPU, IPU_CMD, IPU_IN_FIFO, IPU_OUT_FIFO, IPU_REGS_LEN,
};

/// Which IPU channel (0 = channel 3, 1 = channel 4) a CHCR address is.
fn ipu_chcr(a: u32) -> Option<usize> {
    [DMA_FROM_IPU, DMA_TO_IPU]
        .iter()
        .position(|&ch| DMA_CHANNELS[ch] == a)
}

impl Devices {
    /// Copies the IPU channels' progress into their registers, reports DMA
    /// ends (D_STAT CIS, DMA interrupt) and the IPU interrupt.
    fn ipu_sync(&mut self) {
        for (i, ch) in [DMA_FROM_IPU, DMA_TO_IPU].into_iter().enumerate() {
            let c = &mut self.ipu.ch[i];
            let moved = std::mem::take(&mut c.moved);
            let (dirty, done) = (std::mem::take(&mut c.dirty), std::mem::take(&mut c.done));
            let regs = [c.chcr, c.madr, c.qwc, c.tadr];
            self.dma_qwords[ch] += moved;
            if dirty {
                let base = DMA_CHANNELS[ch];
                for (k, r) in regs.into_iter().enumerate() {
                    self.set_reg(base + 0x10 * k as u32, 4, r as u64);
                }
            }
            if done {
                let stat = self.reg(D_STAT, 4) as u32;
                self.set_reg(D_STAT, 4, (stat | 1 << ch) as u64);
                self.dma_irq |= 1 << ch;
                self.dma_transfers[ch] += 1;
            }
        }
        if std::mem::take(&mut self.ipu.core.irq) {
            self.irq_causes |= 1 << INTC_IPU;
        }
    }

    /// IPU reads: registers and the output FIFO window.
    pub(super) fn ipu_read(&mut self, mem: &mut [u8], a: u32, n: u32) -> Option<u64> {
        let v = if (IPU_CMD..IPU_CMD + IPU_REGS_LEN).contains(&a) {
            self.ipu.read_reg(a, n, mem, &mut self.scratchpad)
        } else if (IPU_OUT_FIFO..IPU_OUT_FIFO + 16).contains(&a) {
            self.ipu
                .fifo_read(a - IPU_OUT_FIFO, n, mem, &mut self.scratchpad)
        } else {
            return None;
        };
        self.ipu_sync();
        Some(v)
    }

    /// IPU writes: registers, the input FIFO window and the CHCR of
    /// channels 3/4. `false` = not an IPU address.
    pub(super) fn ipu_write(&mut self, mem: &mut [u8], a: u32, n: u32, v: u64) -> bool {
        if (IPU_CMD..IPU_CMD + IPU_REGS_LEN).contains(&a) {
            self.ipu.write_reg(a, n, v, mem, &mut self.scratchpad);
        } else if (IPU_IN_FIFO..IPU_IN_FIFO + 16).contains(&a) {
            self.ipu
                .fifo_write(a - IPU_IN_FIFO, n, v, mem, &mut self.scratchpad);
        } else if let Some(i) = ipu_chcr(a).filter(|_| n >= 4) {
            self.set_reg(a, n, v);
            let regs = [0, 0x10, 0x20, 0x30].map(|o| self.reg(a + o, 4) as u32);
            self.ipu.dma_chcr(i, regs, mem, &mut self.scratchpad);
        } else {
            return false;
        }
        self.ipu_sync();
        true
    }
}
