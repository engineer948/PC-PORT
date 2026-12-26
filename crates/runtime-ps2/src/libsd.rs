// SPDX-License-Identifier: GPL-3.0-or-later
//! HLE libsd, the IOP sound library (D109, D122), driving the SPU2 model
//! ([`crate::spu2`]): voice and core parameters, switches (KON/KOFF/ENDX),
//! addresses (SSA/LSAX/NAX), core attributes, voice transfers between IOP
//! and sound RAM, and AutoDMA block transfers that stream PCM into a core's
//! input with the transfer interrupt handler called per (half) buffer as
//! guest time passes.
//!
//! Facts from ps2sdk's open libsd (`common/include/libsd-common.h`,
//! `iop/sound/libsd/src/{freesd,voice,block,batch}.c`, AFL-2.0; numbers,
//! encodings and observable behaviour only, no code copied): the entry
//! encodings (`SD_VOICE(core, v) = core | v << 1`, parameter number in bits
//! 8..15, bit 7 = core parameter), the parameter / switch / address
//! numbering, byte addresses with 16-byte granularity (EEA: 128 KiB),
//! `SD_CORE_ATTR` bit positions, transfer modes, the handler call
//! `handler(core, arg)` (else `callback(0)`), BlockTrans halving the size in
//! loop mode and BlockTransStatus `(half << 24) | DMA address`, and the
//! state `sceSdInit` leaves (voice registers, the silent loop block at
//! 0x5000, MMIX 0xFF0 / 0xFFC, EEA, core attributes). The AutoDMA data
//! format (512 bytes of left samples, then 512 bytes of right samples, per
//! 256 frames) is the SPU2 behaviour PCSX2 models (GPL-3.0-or-later, facts
//! only). CREDITS.md.

use crate::iopcpu::IopCpu;
use crate::spu2::{Spu2, CORES, MMIX_INPUT_L, MMIX_INPUT_R, RAM_BYTES, VOICES};

/// Voice parameters (`SD_VPARAM_*` >> 8).
const VP_VOLL: u32 = 0;
const VP_VOLR: u32 = 1;
const VP_PITCH: u32 = 2;
const VP_ADSR1: u32 = 3;
const VP_ADSR2: u32 = 4;
const VP_ENVX: u32 = 5;
const VP_VOLXL: u32 = 6;
const VP_VOLXR: u32 = 7;
/// Core parameters: MMIX (8) .. MVOLXR (0x12).
const P_MMIX: u32 = 8;
const P_LAST: u32 = 0x12;
const CORE_PARAMS: usize = (P_LAST - P_MMIX + 1) as usize;
const P_MVOLL: u32 = 9;
const P_MVOLR: u32 = 0xA;
const P_EVOLL: u32 = 0xB;
const P_EVOLR: u32 = 0xC;
const P_AVOLL: u32 = 0xD;
const P_AVOLR: u32 = 0xE;
const P_BVOLL: u32 = 0xF;
const P_BVOLR: u32 = 0x10;
/// Switches: PMON (0x13) .. VMIXER (0x1B).
const S_PMON: u32 = 0x13;
const S_KON: u32 = 0x15;
const S_KOFF: u32 = 0x16;
const S_ENDX: u32 = 0x17;
const S_VMIXL: u32 = 0x18;
const S_LAST: u32 = 0x1B;
const SWITCHES: usize = (S_LAST - S_PMON + 1) as usize;
/// Addresses.
const A_ESA: u32 = 0x1C;
const A_EEA: u32 = 0x1D;
const A_TSA: u32 = 0x1E;
const A_IRQA: u32 = 0x1F;
const VA_SSA: u32 = 0x20;
const VA_LSAX: u32 = 0x21;
const VA_NAX: u32 = 0x22;
/// Core attributes (entry & !1).
const CA_NOISE_CLK: u32 = 0x8;
const CA_SPDIF_MODE: u32 = 0xA;
/// `SD_CORE_ATTR` bits of attributes 2 / 4 / 6 (effects, IRQ, mute).
const CORE_ATTR_SHIFTS: [u32; 3] = [7, 6, 14];
const SPU2_ON: u16 = 1 << 15;
const MUTE: u16 = 1 << 14;
const ENABLE_EFFECTS: u16 = 1 << 7;
const ENABLE_EX_INPUT: u16 = 1;
/// Transfer modes.
const TRANS_WRITE: u32 = 0;
const TRANS_READ: u32 = 1;
const TRANS_STOP: u32 = 2;
const TRANS_WRITE_FROM: u32 = 3;
const TRANS_LOOP: u32 = 0x10;
const TRANS_MODE_IO: u32 = 8;
/// Sound RAM address mask (byte addresses, 16-byte blocks).
const ADDR_MASK: u32 = (RAM_BYTES as u32 - 1) & !15;
/// Where `sceSdInit` puts the silent loop block every voice starts on.
pub const INIT_BLOCK: u32 = 0x5000;
/// AutoDMA: bytes per 256-frame chunk (512 left, then 512 right).
pub const ADMA_CHUNK: u32 = 1024;
const ADMA_CHUNK_FRAMES: u32 = 256;
/// Longest voice transfer (the whole sound RAM).
const MAX_TRANS: u32 = RAM_BYTES as u32;

/// One core's AutoDMA block transfer (IOP RAM → core input).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Adma {
    pub active: bool,
    /// Loop mode: two halves of `half` bytes, played alternately.
    pub looping: bool,
    /// IOP address of the buffer.
    pub addr: u32,
    /// Bytes per half (the whole size without loop mode).
    pub half: u32,
    /// The half being transferred (0/1).
    pub buff: u32,
    /// Bytes of the current half already transferred (whole chunks).
    pub pos: u32,
    /// Frames of the current chunk already played.
    pub frame: u32,
}

impl Adma {
    /// The DMA's current IOP address.
    fn dma_addr(&self) -> u32 {
        self.addr
            .wrapping_add(self.half * self.buff)
            .wrapping_add(self.pos)
    }
}

/// libsd state that is not SPU2 voice state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Libsd {
    /// Transfer interrupt handler per channel: (function, argument).
    pub handlers: [(u32, u32); CORES],
    /// Transfer callbacks (`sceSdSetTransCallback`), used without handler.
    pub callbacks: [u32; CORES],
    /// SPU2 interrupt handler (function, argument) and IRQ callback: stored
    /// (the IRQ address is not modelled, so they are never called).
    pub spu2_handler: (u32, u32),
    pub irq_callback: u32,
    /// Core parameters MMIX..MVOLXR per core (MMIX also in the SPU2).
    pub params: [[u16; CORE_PARAMS]; CORES],
    /// Switches PMON..VMIXER per core as written (ENDX reads the SPU2).
    pub switches: [[u32; SWITCHES]; CORES],
    /// ESA, EEA, TSA, IRQA per core (byte addresses).
    pub addrs: [[u32; 4]; CORES],
    pub core_attr: [u16; CORES],
    pub spdif: u16,
    /// Voice transfer: the last one used I/O mode / it is complete.
    pub vt_io: [bool; CORES],
    pub vt_done: [bool; CORES],
    pub adma: [Adma; CORES],
}

impl Default for Libsd {
    fn default() -> Self {
        Self {
            handlers: [(0, 0); CORES],
            callbacks: [0; CORES],
            spu2_handler: (0, 0),
            irq_callback: 0,
            params: [[0; CORE_PARAMS]; CORES],
            switches: [[0; SWITCHES]; CORES],
            addrs: [[0; 4]; CORES],
            core_attr: [0; CORES],
            spdif: 0,
            vt_io: [false; CORES],
            vt_done: [true; CORES],
            adma: [Adma::default(); CORES],
        }
    }
}

/// An entry's core, voice and parameter number.
fn split(entry: u32) -> (usize, usize, u32) {
    (
        (entry & 1) as usize,
        ((entry >> 1) & 0x1f) as usize,
        (entry >> 8) & 0xff,
    )
}

impl Libsd {
    /// Runs libsd function `f`; `None` for functions not handled here.
    /// `spu` is the SPU2, `cpu` the caller (arguments, IOP RAM, interrupts).
    pub fn call(&mut self, spu: &mut Spu2, cpu: &mut IopCpu, f: u32) -> Option<u32> {
        let a = |i: u32| cpu.arg(i);
        let chan = (a(0) & 1) as usize;
        Some(match f {
            2 => {
                // Quit: transfers stop.
                self.adma = [Adma::default(); CORES];
                0
            }
            4 => {
                self.init(spu, a(0) & 1);
                0
            }
            5 => {
                self.set_param(spu, a(0) & 0xffff, a(1) as u16);
                0
            }
            6 => self.get_param(spu, a(0) & 0xffff) as u32,
            7 => {
                self.set_switch(spu, a(0) & 0xffff, a(1));
                0
            }
            8 => self.get_switch(spu, a(0) & 0xffff),
            9 => {
                self.set_addr(spu, a(0) & 0xffff, a(1));
                0
            }
            10 => self.get_addr(spu, a(0) & 0xffff),
            11 => {
                self.set_core_attr(a(0) & 0xffff, a(1) as u16);
                0
            }
            12 => self.get_core_attr(a(0) & 0xffff) as u32,
            13 => note2pitch(a(0) as u16, a(1) as u16, a(2) as u16, a(3) as i16) as u32,
            14 => pitch2note(a(0) as u16, a(1) as u16, a(2) as u16) as u32,
            15 => self.proc_batch(spu, cpu, a(0), a(1), a(2).min(4096)),
            17 => self.voice_trans(spu, cpu, chan, a(1) & 0xffff, a(2), a(3), a(4)),
            18 => self.block_trans(chan, a(1) & 0xffff, a(2), a(3), a(4)),
            19 => {
                // VoiceTransStatus(chan, flag): transfers end at once.
                (self.vt_io[chan] || self.vt_done[chan]) as u32
            }
            20 => self.block_status(chan),
            21 => std::mem::replace(&mut self.callbacks[chan], a(1)),
            22 => std::mem::replace(&mut self.irq_callback, a(0)),
            26 => {
                let old = self.handlers[chan].0;
                self.handlers[chan] = (a(1), a(2));
                old
            }
            27 => {
                let old = self.spu2_handler.0;
                self.spu2_handler = (a(0), a(1));
                old
            }
            28 => self.handlers[chan].1,
            29 => self.spu2_handler.1,
            // StopTrans(chan): like BlockTrans STOP.
            30 => self.stop(chan),
            // ProcBatchEx, effect attributes / work area (reverb is not
            // modelled): accepted, 0 (as in D109).
            16 | 23 | 24 | 25 | 31 => 0,
            _ => return None,
        })
    }

    /// `sceSdInit`: the voice and core state the library sets up.
    fn init(&mut self, spu: &mut Spu2, flag: u32) {
        // Handlers, callbacks and transfers are reset; registers the init
        // does not write keep their values.
        *self = Libsd {
            params: self.params,
            addrs: self.addrs,
            spdif: self.spdif,
            ..Libsd::default()
        };
        if flag == 0 {
            spu.input = Default::default();
        }
        // The silent loop block every voice points at.
        let mut block = [0u8; 16];
        block[..2].copy_from_slice(&[0x07, 0x07]);
        spu.write_ram(INIT_BLOCK, &block);
        spu.write_ram(INIT_BLOCK + 2, &[0x07; 14]);
        spu.write_ram(INIT_BLOCK + 16, &[0; 16]);
        for core in 0..CORES {
            for v in 0..VOICES {
                let vo = spu.voice_mut(core, v);
                (vo.voll, vo.volr, vo.pitch, vo.adsr1, vo.adsr2) = (0, 0, 0x3fff, 0, 0);
                spu.set_ssa(core, v, INIT_BLOCK);
            }
            spu.key_on(core, (1 << VOICES) - 1);
            spu.key_off(core, (1 << VOICES) - 1);
            spu.endx[core] = 0;
            let all = (1 << VOICES) - 1;
            for s in S_VMIXL..=S_LAST {
                self.switches[core][(s - S_PMON) as usize] = all;
            }
            self.switches[core][(S_KON - S_PMON) as usize] = all;
            self.switches[core][(S_KOFF - S_PMON) as usize] = all;
            let mut attr = SPU2_ON | MUTE;
            if flag != 0 {
                attr |= ENABLE_EFFECTS;
            }
            if core == 1 {
                attr |= ENABLE_EX_INPUT;
            }
            self.core_attr[core] = attr;
            let mmix = [0xff0, 0xffc][core];
            self.write_core_param(spu, core, P_MMIX, mmix);
            let avol = [0, 0x7fff][core];
            self.write_core_param(spu, core, P_AVOLL, avol);
            self.write_core_param(spu, core, P_AVOLR, avol);
            self.write_core_param(spu, core, P_BVOLL, 0);
            self.write_core_param(spu, core, P_BVOLR, 0);
            if flag == 0 {
                for p in [P_MVOLL, P_MVOLR, P_EVOLL, P_EVOLR] {
                    self.write_core_param(spu, core, p, 0);
                }
                self.addrs[core][(A_EEA - A_ESA) as usize] = [0xe, 0xf][core] << 17;
            }
        }
    }

    fn write_core_param(&mut self, spu: &mut Spu2, core: usize, p: u32, val: u16) {
        self.params[core][(p - P_MMIX) as usize] = val;
        if p == P_MMIX {
            spu.mmix[core] = val;
        }
    }

    fn set_param(&mut self, spu: &mut Spu2, entry: u32, val: u16) {
        let (core, v, p) = split(entry);
        if (P_MMIX..=P_LAST).contains(&p) {
            self.write_core_param(spu, core, p, val);
            return;
        }
        if v >= VOICES {
            return;
        }
        let vo = spu.voice_mut(core, v);
        match p {
            VP_VOLL => vo.voll = val,
            VP_VOLR => vo.volr = val,
            VP_PITCH => vo.pitch = val,
            VP_ADSR1 => vo.adsr1 = val,
            VP_ADSR2 => vo.adsr2 = val,
            _ => {} // ENVX / VOLX: read-only in this model
        }
    }

    fn get_param(&self, spu: &Spu2, entry: u32) -> u16 {
        let (core, v, p) = split(entry);
        if (P_MMIX..=P_LAST).contains(&p) {
            return self.params[core][(p - P_MMIX) as usize];
        }
        if v >= VOICES {
            return 0;
        }
        let vo = spu.voice(core, v);
        // Current volume: the fixed volume while sounding.
        let volx = |reg: u16| {
            if vo.active {
                crate::spu2::vol_gain(reg) as i16 as u16
            } else {
                0
            }
        };
        match p {
            VP_VOLL => vo.voll,
            VP_VOLR => vo.volr,
            VP_PITCH => vo.pitch,
            VP_ADSR1 => vo.adsr1,
            VP_ADSR2 => vo.adsr2,
            VP_ENVX => spu.envx(core, v),
            VP_VOLXL => volx(vo.voll),
            VP_VOLXR => volx(vo.volr),
            _ => 0,
        }
    }

    fn set_switch(&mut self, spu: &mut Spu2, entry: u32, val: u32) {
        let (core, _, s) = split(entry);
        if !(S_PMON..=S_LAST).contains(&s) {
            return;
        }
        let val = val & ((1 << VOICES) - 1);
        self.switches[core][(s - S_PMON) as usize] = val;
        match s {
            S_KON => spu.key_on(core, val),
            S_KOFF => spu.key_off(core, val),
            // Writing ENDX clears it.
            S_ENDX => spu.endx[core] = 0,
            _ => {}
        }
    }

    fn get_switch(&self, spu: &Spu2, entry: u32) -> u32 {
        let (core, _, s) = split(entry);
        match s {
            S_ENDX => spu.endx[core] & ((1 << VOICES) - 1),
            S_PMON..=S_LAST => self.switches[core][(s - S_PMON) as usize],
            _ => 0,
        }
    }

    fn set_addr(&mut self, spu: &mut Spu2, entry: u32, val: u32) {
        let (core, v, a) = split(entry);
        let addr = val & ADDR_MASK;
        match a {
            A_ESA..=A_IRQA => {
                let val = if a == A_EEA { val & !0x1ffff } else { addr };
                self.addrs[core][(a - A_ESA) as usize] = val & (RAM_BYTES as u32 - 1);
            }
            VA_SSA if v < VOICES => spu.set_ssa(core, v, addr),
            VA_LSAX if v < VOICES => spu.set_lsa(core, v, addr),
            VA_NAX if v < VOICES => spu.set_nax(core, v, addr),
            _ => {}
        }
    }

    fn get_addr(&self, spu: &Spu2, entry: u32) -> u32 {
        let (core, v, a) = split(entry);
        match a {
            A_EEA => self.addrs[core][(A_EEA - A_ESA) as usize] | 0x1ffff,
            A_ESA..=A_IRQA => self.addrs[core][(a - A_ESA) as usize],
            VA_SSA if v < VOICES => spu.voice(core, v).ssa,
            VA_LSAX if v < VOICES => spu.voice(core, v).lsa,
            VA_NAX if v < VOICES => spu.voice(core, v).nax,
            _ => 0,
        }
    }

    fn set_core_attr(&mut self, entry: u32, val: u16) {
        let core = (entry & 1) as usize;
        match entry & !1 {
            CA_NOISE_CLK => {
                self.core_attr[core] = (self.core_attr[core] & !0x3f00) | ((val & 0x3f) << 8)
            }
            CA_SPDIF_MODE => self.spdif = val,
            e @ (2 | 4 | 6) => {
                let b = CORE_ATTR_SHIFTS[(e / 2 - 1) as usize];
                self.core_attr[core] = (self.core_attr[core] & !(1 << b)) | ((val & 1) << b);
            }
            _ => {}
        }
    }

    fn get_core_attr(&self, entry: u32) -> u16 {
        let core = (entry & 1) as usize;
        match entry & !1 {
            CA_NOISE_CLK => (self.core_attr[core] >> 8) & 0x3f,
            CA_SPDIF_MODE => self.spdif,
            e @ (2 | 4 | 6) => (self.core_attr[core] >> CORE_ATTR_SHIFTS[(e / 2 - 1) as usize]) & 1,
            _ => 0,
        }
    }

    /// `sceSdProcBatch(batch, rets, num)`: 8-byte commands (func u16,
    /// entry u16, value u32); results go to `rets` when non-null. Returns
    /// the commands run, `-1 - i` at an unknown command `i`.
    fn proc_batch(
        &mut self,
        spu: &mut Spu2,
        cpu: &mut IopCpu,
        batch: u32,
        rets: u32,
        num: u32,
    ) -> u32 {
        for i in 0..num {
            let at = batch.wrapping_add(8 * i);
            let func = cpu.r16(at) as u32;
            let entry = cpu.r16(at.wrapping_add(2)) as u32;
            let value = cpu.r32(at.wrapping_add(4));
            let ret = match func {
                1 => {
                    self.set_param(spu, entry, value as u16);
                    0
                }
                2 => {
                    self.set_switch(spu, entry, value);
                    0
                }
                3 => {
                    self.set_addr(spu, entry, value);
                    0
                }
                4 => {
                    self.set_core_attr(entry, value as u16);
                    0
                }
                // WRITEIOP: store `entry` at IOP address `value`.
                5 => {
                    cpu.w32(value, entry);
                    0
                }
                // WRITEEE / EERETURN (SIF DMA to the EE): not modelled.
                6 | 7 => 0,
                0x11 => self.get_param(spu, entry) as u32,
                0x12 => self.get_switch(spu, entry),
                0x13 => self.get_addr(spu, entry),
                0x14 => self.get_core_attr(entry) as u32,
                _ => return (-1 - i as i32) as u32,
            };
            if rets != 0 {
                cpu.w32(rets.wrapping_add(4 * i), ret);
            }
        }
        num
    }

    /// `sceSdVoiceTrans(chan, mode, iopaddr, spuaddr, size)`: copies at
    /// once (DMA in whole 64-byte blocks, I/O mode in halfwords); a DMA
    /// transfer then raises the channel's transfer interrupt. Returns the
    /// size, -1 if the channel is busy with a block transfer or the mode is
    /// not a transfer.
    #[allow(clippy::too_many_arguments)]
    fn voice_trans(
        &mut self,
        spu: &mut Spu2,
        cpu: &mut IopCpu,
        chan: usize,
        mode: u32,
        iop: u32,
        spuaddr: u32,
        size: u32,
    ) -> u32 {
        let io = mode & TRANS_MODE_IO != 0;
        let dir = mode & 3;
        if self.adma[chan].active || (dir != TRANS_WRITE && (io || dir != TRANS_READ)) {
            return u32::MAX;
        }
        let n = if io {
            (size.min(MAX_TRANS) + 1) & !1
        } else {
            (size.min(MAX_TRANS) + 63) & !63
        };
        let start = spuaddr & (RAM_BYTES as u32 - 2);
        if dir == TRANS_WRITE {
            let data = cpu.read_bytes(iop, n);
            spu.write_ram(start, &data);
        } else {
            for k in 0..n {
                cpu.w8(iop.wrapping_add(k), spu.ram_byte(start.wrapping_add(k)));
            }
        }
        self.addrs[chan][(A_TSA - A_ESA) as usize] = start;
        self.vt_io[chan] = io;
        self.vt_done[chan] = true;
        if !io {
            self.interrupt(cpu, chan);
        }
        size
    }

    /// Queues channel `chan`'s transfer interrupt: the handler, else the
    /// callback. False when neither is set.
    pub fn interrupt(&self, cpu: &mut IopCpu, chan: usize) -> bool {
        let (h, arg) = self.handlers[chan];
        if h != 0 {
            cpu.queue_isr(h, [chan as u32, arg, 0, 0]);
            true
        } else if self.callbacks[chan] != 0 {
            cpu.queue_isr(self.callbacks[chan], [0; 4]);
            true
        } else {
            false
        }
    }

    /// `sceSdBlockTrans(chan, mode, iopaddr, size[, startaddr])`.
    fn block_trans(&mut self, chan: usize, mode: u32, iop: u32, size: u32, start: u32) -> u32 {
        let dir = mode & 3;
        match dir {
            TRANS_STOP => return self.stop(chan),
            // Reading the cores' output back is not modelled.
            TRANS_READ => return u32::MAX,
            _ => {}
        }
        if self.adma[chan].active {
            return u32::MAX;
        }
        let looping = mode & TRANS_LOOP != 0;
        let half = if looping { size / 2 } else { size }.min(MAX_TRANS);
        if half == 0 {
            return u32::MAX;
        }
        let mut adma = Adma {
            active: true,
            looping,
            addr: iop,
            half,
            buff: 0,
            pos: 0,
            frame: 0,
        };
        if dir == TRANS_WRITE_FROM && start != 0 {
            let mut off = start.wrapping_sub(iop);
            if off > half {
                if !looping {
                    return u32::MAX;
                }
                off -= half;
                adma.buff = 1;
            }
            // Starts on a whole chunk.
            adma.pos = off.next_multiple_of(ADMA_CHUNK).min(half);
        }
        self.adma[chan] = adma;
        self.addrs[chan][(A_TSA - A_ESA) as usize] = 0;
        0
    }

    /// `sceSdBlockTransStatus(chan)`: `(half << 24) | DMA address` (address
    /// 0 when no transfer runs).
    fn block_status(&self, chan: usize) -> u32 {
        let a = &self.adma[chan];
        let addr = if a.active { a.dma_addr() } else { 0 };
        (a.buff << 24) | (addr & 0xff_ffff)
    }

    /// Stops channel `chan`'s block transfer; its DMA address, 0 if none.
    fn stop(&mut self, chan: usize) -> u32 {
        let a = &mut self.adma[chan];
        let r = if a.active { a.dma_addr() } else { 0 };
        a.active = false;
        r
    }

    /// Streams `frames` 48 kHz frames of every running block transfer from
    /// IOP RAM (`ram`, empty = zeros) into the SPU2 cores' input queues.
    /// Returns the channels whose (half) buffer finished, in order: their
    /// transfer interrupt is due. A one-shot transfer stops after its
    /// buffer and turns its core's dry input mix off, like the library.
    pub fn stream(&mut self, spu: &mut Spu2, ram: &[u8], frames: u32) -> Vec<usize> {
        let mut done = Vec::new();
        let rd = |a: u32| -> i16 {
            let b = |k: u32| {
                ram.get((a.wrapping_add(k) as usize) % crate::iop::IOP_RAM_SIZE)
                    .copied()
                    .unwrap_or(0)
            };
            i16::from_le_bytes([b(0), b(1)])
        };
        for chan in 0..CORES {
            let mut left = frames;
            while left > 0 && self.adma[chan].active {
                let a = self.adma[chan];
                let base = a.dma_addr();
                let n = (ADMA_CHUNK_FRAMES - a.frame).min(left);
                for j in a.frame..a.frame + n {
                    let l = rd(base.wrapping_add(2 * j));
                    let r = rd(base.wrapping_add(ADMA_CHUNK / 2 + 2 * j));
                    spu.input[chan].push_back((l, r));
                }
                left -= n;
                let a = &mut self.adma[chan];
                a.frame += n;
                if a.frame < ADMA_CHUNK_FRAMES {
                    continue;
                }
                a.frame = 0;
                a.pos += ADMA_CHUNK;
                if a.pos < a.half {
                    continue;
                }
                done.push(chan);
                if a.looping {
                    a.buff ^= 1;
                    a.pos = 0;
                } else {
                    a.active = false;
                    let mmix = spu.mmix[chan] & !(MMIX_INPUT_L | MMIX_INPUT_R);
                    self.write_core_param(spu, chan, P_MMIX, mmix);
                }
            }
        }
        done
    }
}

/// `floor(0x8000 · 2^(i/12))`, i = 0..11, then `floor(0x8000 · 2^(i/1536))`,
/// i = 0..127 (semitones, then 1/128 semitones; every value is at least
/// 0.002 away from an integer, so the float rounding cannot differ).
fn pitch_table() -> &'static [u32; 140] {
    static T: std::sync::OnceLock<[u32; 140]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        std::array::from_fn(|i| {
            let e = if i < 12 {
                i as f64 / 12.0
            } else {
                (i - 12) as f64 / 1536.0
            };
            (32768.0 * e.exp2()).floor() as u32
        })
    })
}

/// `sceSdNote2Pitch(center_note, center_fine, note, fine)`: the pitch that
/// plays `note` + `fine`/128 semitones when `center_note` +
/// `center_fine`/128 plays at 0x1000. Two octaves and more above the
/// centre stay in 0x4000..0x7fff, like the library.
pub fn note2pitch(center_note: u16, center_fine: u16, note: u16, fine: i16) -> u16 {
    let t = (note as i32 - center_note as i32) * 128 + fine as i32 + center_fine as i32;
    let (octave, rem) = (t.div_euclid(1536), t.rem_euclid(1536));
    let tab = pitch_table();
    let p = (tab[(rem / 128) as usize] * tab[12 + (rem % 128) as usize]) >> 16;
    let shift = octave - 2;
    if shift >= 0 {
        p as u16
    } else if shift < -30 {
        0
    } else {
        ((p + (1 << (-shift - 1))) >> -shift) as u16
    }
}

/// `sceSdPitch2Note(center_note, center_fine, pitch)`: the note (high
/// byte) and fine tune (low byte, even) that [`note2pitch`] maps to the
/// largest pitch not above `pitch` (pitches clamp at 0x3fff).
pub fn pitch2note(center_note: u16, center_fine: u16, pitch: u16) -> u16 {
    let pitch = pitch.min(0x3fff);
    // Fine steps relative to the centre: note2pitch grows with t here.
    let at = |t: i32| -> u16 {
        let n = center_note as i32 + t.div_euclid(128);
        note2pitch(
            center_note,
            0,
            n.clamp(0, 0xffff) as u16,
            t.rem_euclid(128) as i16,
        )
    };
    let (mut lo, mut hi): (i32, i32) = (-128 * 128, 2 * 1536 - 1);
    while lo < hi {
        let mid = (lo + hi + 1).div_euclid(2);
        if at(mid) <= pitch {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let total = center_note as i32 * 128 + center_fine as i32 + lo;
    let (n, f) = (total.div_euclid(128), total.rem_euclid(128));
    (((n << 8) | (f & 0x7e)) & 0xfffe) as u16
}
