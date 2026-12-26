// SPDX-License-Identifier: GPL-3.0-or-later
//! PS2 memory-mapped devices for the interpreter (DECISIONS D38), step 1:
//! scratchpad, a sparse register store for 0x1000_0000..0x2000_0000 (EE and
//! GS registers, VU memory, ...) and the DMA controller, whose transfers
//! complete immediately. GIF data (channel 2) goes to the GS software
//! renderer (`pc-port-gpu-ps2`, D39; the first qwords are also kept in a small
//! log); other channels are counted. The VU0/VU1 micro and data memories are
//! real byte arrays (`pc-port-arch-vu`, D59) mapped at 0x1100_0000.. so the EE
//! can load microprograms and data with plain loads/stores.
//!
//! Register addresses and DMA tag layout are from public PS2 hardware
//! documentation as remembered — UNVERIFIED until checked against a hardware
//! test (LESSONS "Unverified assumptions"). The VU memory windows (VU0 micro
//! 0x1100_0000 / data 0x1100_4000, 4 KiB each; VU1 micro 0x1100_8000 / data
//! 0x1100_C000, 16 KiB each) are likewise UNVERIFIED.

use pc_port_arch_mips::interp::Bus;
use std::collections::HashMap;

mod ipu_bus;
mod spr;

pub const SCRATCHPAD: u32 = 0x7000_0000;
pub const SCRATCHPAD_SIZE: u32 = 16 * 1024;
const DEV_BASE: u32 = 0x1000_0000;
const DEV_END: u32 = 0x2000_0000;
const PAGE: u32 = 4096;
/// At most this many 4 KiB register pages are kept (64 MiB would be absurd).
const MAX_PAGES: usize = 1024;

/// DMA channel register blocks (CHCR at +0, MADR +0x10, QWC +0x20, TADR +0x30).
pub const DMA_CHANNELS: [u32; 10] = [
    0x1000_8000, // 0 VIF0
    0x1000_9000, // 1 VIF1
    0x1000_A000, // 2 GIF
    0x1000_B000, // 3 fromIPU
    0x1000_B400, // 4 toIPU
    0x1000_C000, // 5 SIF0
    0x1000_C400, // 6 SIF1
    0x1000_C800, // 7 SIF2
    0x1000_D000, // 8 fromSPR
    0x1000_D400, // 9 toSPR
];
pub const DMA_GIF: usize = 2;
pub const DMA_VIF0: usize = 0;
pub const DMA_VIF1: usize = 1;
/// VIF0 register block / FIFO window (public register map; hardware-truth
/// tests dma/vif/*, D93).
pub const VIF0_REGS: u32 = 0x1000_3800;
pub const VIF0_FIFO: u32 = 0x1000_4000;
/// GIF_STAT: bit 0 M3R (GIF_MODE mask), bit 1 M3P (MSKPATH3).
pub const GIF_STAT: u32 = 0x1000_3020;
/// INTC cause numbers of the VIF interrupts (VIF0 = 4, VIF1 = 5).
const INTC_VIF: [u32; 2] = [4, 5];
/// VIF FIFO capacity in qwords (VIF0 8, VIF1 16): a DMA keeps filling the
/// FIFO behind a stalled VIF until it is full, so small transfers complete.
const VIF_FIFO_QW: [usize; 2] = [8, 16];
/// VIF1 register block (D62, UNVERIFIED).
pub const VIF1_REGS: u32 = 0x1000_3C00;
/// VIF1 FIFO window (D63, UNVERIFIED): stores feed words to VIF1.
pub const VIF1_FIFO: u32 = 0x1000_5000;
/// GIF_MODE: bit 0 M3R masks PATH3 (D63, UNVERIFIED).
pub const GIF_MODE: u32 = 0x1000_3010;
pub const D_STAT: u32 = 0x1000_E010;
pub const I_STAT: u32 = 0x1000_F000;
pub const I_MASK: u32 = 0x1000_F010;
const CHCR_STR: u32 = 1 << 8;
const CHCR_TIE: u32 = 1 << 7;
/// Tag transfer enable: the upper 64 bits of a chain tag go to the VIF.
const CHCR_TTE: u32 = 1 << 6;
/// Maximum DMA tags followed per transfer / GIF qwords kept per run.
const MAX_TAGS: u32 = 1 << 16;
pub const MAX_GIF_LOG: usize = 4096;
/// GS privileged registers used for the displayed frame.
pub const GS_PMODE: u32 = 0x1200_0000;
pub const GS_DISPFB1: u32 = 0x1200_0070;
pub const GS_DISPLAY1: u32 = 0x1200_0080;
pub const GS_DISPFB2: u32 = 0x1200_0090;
pub const GS_DISPLAY2: u32 = 0x1200_00A0;
/// GS CSR: bits 0..=4 (SIGNAL, FINISH, HSINT, VSINT, EDWINT) are events,
/// write 1 to clear; bit 13 = FIELD (toggles every VSync).
pub const GS_CSR: u32 = 0x1200_1000;
pub const GS_CSR_VSINT: u64 = 1 << 3;
/// GS SIGLBLID: SIGID (bits 0..32) and LBLID (bits 32..64), set by the
/// SIGNAL/LABEL general registers (D48).
pub const GS_SIGLBLID: u32 = 0x1200_1080;
pub const GS_CSR_FIELD: u64 = 1 << 13;
/// VU memory windows on the EE bus (UNVERIFIED): base addresses and sizes.
pub const VU0_MICRO: u32 = 0x1100_0000;
pub const VU0_DATA: u32 = 0x1100_4000;
pub const VU1_MICRO: u32 = 0x1100_8000;
pub const VU1_DATA: u32 = 0x1100_C000;
const VU0_SIZE: u32 = 4 * 1024;
const VU1_SIZE: u32 = 16 * 1024;

/// A frame requested at a GS queue position ([`Devices::request_frame`]).
pub type FrameTicket = pc_port_gpu_ps2::pipe::Ticket<Option<pc_port_gpu_ps2::Frame>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Devices {
    pub scratchpad: Vec<u8>,
    pages: HashMap<u32, Vec<u8>>,
    /// Qwords sent to the GIF (channel 2), oldest first, capped.
    pub gif_log: Vec<[u8; 16]>,
    /// Qwords transferred per DMA channel (including dropped GIF data).
    pub dma_qwords: [u64; 10],
    /// Completed DMA transfers per channel.
    pub dma_transfers: [u64; 10],
    /// The GS (software renderer) fed by GIF DMA, optionally on its own
    /// thread (D110); read it through `gs.lock()` (a sync point).
    pub gs: pc_port_gpu_ps2::pipe::GsPipe,
    /// The guest-visible GS answers of the GIF stream (SIGNAL / FINISH
    /// events, SIGLBLID), computed here without waiting for the GS (D110).
    pub gif_front: pc_port_gpu_ps2::front::GifFront,
    /// GS SIGNAL/FINISH events not yet seen by the INTC (CSR bit layout).
    pub gs_irq: u64,
    /// DMA channels that completed since the run loop last looked (bit n =
    /// channel n): the DMA-end interrupt source (D55).
    pub dma_irq: u32,
    /// Vector units; their memories are visible to the EE over MMIO.
    pub vu0: pc_port_arch_vu::Vu,
    pub vu1: pc_port_arch_vu::Vu,
    /// VIF1, fed by DMA channel 1 (D62) and the FIFO window (D63).
    pub vif1: crate::vif::Vif1,
    /// VIF0, fed by DMA channel 0 and its FIFO window; runs VU0.
    pub vif0: crate::vif::Vif1,
    /// INTC causes raised by devices since the run loop last looked (bit n
    /// = cause n; D63: VIF1 i-bit).
    pub irq_causes: u32,
    /// A channel-1 DMA suspended by a VIF1 stall (D63): the open tag's end
    /// flag and the call stack, resumed by FBRST.STC.
    vif_dma_suspended: [Option<(bool, Vec<u32>)>; 2],
    /// A GIF DMA (channel 2) started while PATH3 was masked (D63).
    pub path3_held: bool,
    /// EE timers T0..T3 (D64).
    pub timers: crate::timers::Timers,
    /// Instruction clock of the access being executed (set by the run loop;
    /// the timers count from it, D64).
    pub clock: u64,
    /// Wall-clock profile (`run --profile`, D77); `None` = off.
    pub profile: Option<crate::profile::Profile>,
    /// Route DMA/VIF1/VU1/GS transfers through the frozen pre-speed-up
    /// paths (test oracle, see [`Devices::reference_paths`]).
    reference: bool,
    /// The IPU with DMA channels 3/4 (D125).
    pub ipu: crate::ipu::Ipu,
}

impl Default for Devices {
    fn default() -> Self {
        Devices {
            scratchpad: vec![0; SCRATCHPAD_SIZE as usize],
            pages: HashMap::new(),
            gif_log: Vec::new(),
            dma_qwords: [0; 10],
            dma_transfers: [0; 10],
            gs: Default::default(),
            gif_front: Default::default(),
            gs_irq: 0,
            dma_irq: 0,
            vu0: pc_port_arch_vu::Vu::new(pc_port_arch_vu::VuKind::Vu0),
            vu1: pc_port_arch_vu::Vu::new(pc_port_arch_vu::VuKind::Vu1),
            vif1: crate::vif::Vif1::default(),
            vif0: crate::vif::Vif1::new_vif0(),
            irq_causes: 0,
            vif_dma_suspended: [None, None],
            path3_held: false,
            timers: crate::timers::Timers::at_boot(),
            clock: 0,
            profile: None,
            reference: false,
            ipu: Default::default(),
        }
    }
}

/// Physical address of a device access, or `None` for RAM/other.
fn device_addr(addr: u32) -> Option<u32> {
    let phys = if (0x8000_0000..0xC000_0000).contains(&addr) {
        addr & 0x1FFF_FFFF
    } else {
        addr
    };
    (DEV_BASE..DEV_END).contains(&phys).then_some(phys)
}

/// `qwc` qwords of RAM at `addr` as a slice when they lie inside `mem`
/// without wrapping (what [`Devices::dma_qword`] reads byte by byte);
/// `None` for scratchpad sources or wrapping ranges.
fn dma_slice(mem: &[u8], addr: u32, qwc: u32) -> Option<&[[u8; 16]]> {
    let (a, n) = (addr as usize, 16 * qwc as usize);
    (addr & 0x8000_0000 == 0 && a + n <= mem.len()).then(|| mem[a..a + n].as_chunks::<16>().0)
}

/// Which VU memory a physical address falls in: (is_data, is_vu1, offset).
fn vu_window(a: u32) -> Option<(bool, bool, u32)> {
    [
        (VU0_MICRO, VU0_SIZE, false, false),
        (VU0_DATA, VU0_SIZE, true, false),
        (VU1_MICRO, VU1_SIZE, false, true),
        (VU1_DATA, VU1_SIZE, true, true),
    ]
    .into_iter()
    .find(|&(b, sz, ..)| (b..b + sz).contains(&a))
    .map(|(b, _, data, vu1)| (data, vu1, a - b))
}

impl Devices {
    /// Test oracle switch: `true` sends every DMA, VIF1 word, VU1 run and GS
    /// transfer through the frozen reference implementations (the code before
    /// the bulk/decode-cache speed-up), `false` (default) uses the fast paths.
    /// Both must leave identical state; `tests/vsync_bench.rs` checks it.
    pub fn reference_paths(&mut self, on: bool) {
        self.reference = on;
        self.vif1.set_reference(on);
        self.vif0.set_reference(on);
        self.gs.lock().set_reference(on);
    }

    /// Starts a profile section (`None` and one branch when profiling is off).
    pub fn prof_in(&mut self, c: crate::profile::Cat) -> Option<crate::profile::Cat> {
        self.profile.as_mut().map(|p| p.enter(c))
    }

    /// Ends the section started by [`Devices::prof_in`].
    pub fn prof_out(&mut self, prev: Option<crate::profile::Cat>) {
        if let (Some(p), Some(prev)) = (self.profile.as_mut(), prev) {
            p.leave(prev);
        }
    }

    /// Moves the GS renderer's draw / transfer times into the profile and
    /// out of the section being timed. With the GS thread (D110) the times
    /// stay in the `Gs` (parallel work, added by the report).
    pub(crate) fn prof_gs(&mut self) {
        use crate::profile::Cat;
        if self.gs.is_threaded() {
            return;
        }
        let t = self.gs.lock().take_timing();
        if let (Some(p), Some(t)) = (self.profile.as_mut(), t) {
            p.credit(Cat::GsDraw, t.draw, t.draws);
            p.credit(Cat::GsTransfer, t.xfer, t.xfers);
            // Replays run at chunk ends, outside any section (D82).
            p.gs_vulkan.time += t.replay;
            p.gs_vulkan.calls += t.replays;
        }
    }

    fn vu_read(&self, (data, vu1, off): (bool, bool, u32), n: u32) -> u64 {
        let vu = if vu1 { &self.vu1 } else { &self.vu0 };
        if data {
            return vu.data_read(off, n) as u64;
        }
        let mask = vu.micro.len() - 1;
        (0..n as usize).fold(0, |v, i| {
            v | (vu.micro[(off as usize + i) & mask] as u64) << (8 * i)
        })
    }

    fn vu_write(&mut self, (data, vu1, off): (bool, bool, u32), n: u32, v: u64) {
        let vu = if vu1 { &mut self.vu1 } else { &mut self.vu0 };
        if data {
            vu.data_write(off, n, v as u128);
            return;
        }
        let mask = vu.micro.len() - 1;
        for i in 0..n as usize {
            vu.micro[(off as usize + i) & mask] = (v >> (8 * i)) as u8;
        }
    }

    fn byte(&self, a: u32) -> u8 {
        self.pages
            .get(&(a / PAGE))
            .map_or(0, |p| p[(a % PAGE) as usize])
    }

    fn set_byte(&mut self, a: u32, b: u8) {
        if !self.pages.contains_key(&(a / PAGE)) {
            if self.pages.len() >= MAX_PAGES {
                return;
            }
            self.pages.insert(a / PAGE, vec![0; PAGE as usize]);
        }
        if let Some(p) = self.pages.get_mut(&(a / PAGE)) {
            p[(a % PAGE) as usize] = b;
        }
    }

    /// Little-endian register read (any size up to 8).
    pub fn reg(&self, a: u32, n: u32) -> u64 {
        (0..n).fold(0, |v, i| {
            v | (self.byte(a.wrapping_add(i)) as u64) << (8 * i)
        })
    }

    pub fn set_reg(&mut self, a: u32, n: u32, v: u64) {
        for i in 0..n {
            self.set_byte(a.wrapping_add(i), (v >> (8 * i)) as u8);
        }
    }

    /// Reads one qword of DMA source memory (bit 31 = scratchpad).
    fn dma_qword(&self, mem: &[u8], addr: u32) -> [u8; 16] {
        let mut q = [0u8; 16];
        for (i, b) in q.iter_mut().enumerate() {
            let a = addr.wrapping_add(i as u32);
            *b = if a & 0x8000_0000 != 0 {
                self.scratchpad[(a % SCRATCHPAD_SIZE) as usize]
            } else {
                mem[(a as usize) & (mem.len() - 1)]
            };
        }
        q
    }

    /// Which VIF a DMA channel feeds.
    fn vif_of(ch: usize) -> Option<usize> {
        match ch {
            DMA_VIF0 => Some(0),
            DMA_VIF1 => Some(1),
            _ => None,
        }
    }

    /// The VIF `n` with the vector unit it starts (VU0 / VU1).
    fn unit(&mut self, n: usize) -> (&mut crate::vif::Vif1, &mut pc_port_arch_vu::Vu) {
        if n == 0 {
            (&mut self.vif0, &mut self.vu0)
        } else {
            (&mut self.vif1, &mut self.vu1)
        }
    }

    fn vif_ref(&self, n: usize) -> &crate::vif::Vif1 {
        if n == 0 {
            &self.vif0
        } else {
            &self.vif1
        }
    }

    /// Transfers `qwc` qwords from `addr` to channel `ch`; returns how many
    /// were taken (fewer only when a stalled VIF's FIFO is full, D63/D93).
    /// Whole blocks: GIF data goes to [`pc_port_gpu_ps2::Gs::gif_qwords`],
    /// VIF data to [`crate::vif::Vif1::words`] in one profile section (the
    /// same state as [`Devices::sink_reference`], qword by qword).
    fn sink(&mut self, ch: usize, mem: &[u8], addr: u32, qwc: u32) -> u32 {
        if self.reference {
            return self.sink_reference(ch, mem, addr, qwc);
        }
        let vif = Self::vif_of(ch);
        let gif_or_vif = ch == DMA_GIF || vif.is_some();
        if qwc == 0 || !gif_or_vif {
            self.dma_qwords[ch] += qwc as u64;
            if gif_or_vif {
                self.gs_events();
            }
            return qwc;
        }
        let copy: Vec<[u8; 16]>;
        let data = match dma_slice(mem, addr, qwc) {
            Some(d) => d,
            None => {
                copy = (0..qwc)
                    .map(|i| self.dma_qword(mem, addr.wrapping_add(16 * i)))
                    .collect();
                &copy[..]
            }
        };
        let taken = if let Some(n) = vif {
            let prof = self.prof_in(crate::profile::Cat::VifVu1);
            let ws = data.as_flattened().as_chunks::<4>().0;
            let mut out = Vec::new();
            let (vf, vu) = self.unit(n);
            let c = vf.words(ws, vu, &mut out);
            let taken = if vf.stalled() {
                // The rest of the qword with the stall is held in the VIF
                // (D63); later qwords keep filling the FIFO until it is full.
                let mut done = if c == 0 { 0 } else { (c - 1) / 4 + 1 };
                for w in &ws[c..4 * done] {
                    vf.word(u32::from_le_bytes(*w), vu, &mut out);
                }
                while done < qwc as usize && vf.held.len() + 4 <= 4 * VIF_FIFO_QW[n] {
                    for w in &ws[4 * done..4 * done + 4] {
                        vf.word(u32::from_le_bytes(*w), vu, &mut out);
                    }
                    done += 1;
                }
                done as u32
            } else {
                qwc
            };
            self.vif_out_many(n, out);
            self.prof_out(prof);
            taken
        } else {
            self.gif_many(data);
            qwc
        };
        self.dma_qwords[ch] += taken as u64;
        self.gs_events();
        taken
    }

    /// Qwords into the GIF in one piece (fast path of [`Devices::gif`]).
    fn gif_many(&mut self, qs: &[[u8; 16]]) {
        if qs.is_empty() {
            return;
        }
        self.gif_front.feed(qs);
        self.gs.gif_qwords(qs);
        if self.profile.is_some() {
            self.prof_gs();
        }
        let room = MAX_GIF_LOG.saturating_sub(self.gif_log.len());
        self.gif_log.extend_from_slice(&qs[..room.min(qs.len())]);
    }

    /// Feeds little-endian words to VIF `n` (D62): TTE tag halves and FIFO
    /// stores. Words after an i-bit stall are held (D63).
    fn vif_words(&mut self, n: usize, bytes: &[u8]) {
        if self.reference {
            return self.vif_words_reference(n, bytes);
        }
        let prof = self.prof_in(crate::profile::Cat::VifVu1);
        let ws = bytes.as_chunks::<4>().0;
        let mut out = Vec::new();
        let (vf, vu) = self.unit(n);
        let c = vf.words(ws, vu, &mut out);
        for w in &ws[c..] {
            vf.word(u32::from_le_bytes(*w), vu, &mut out);
        }
        self.vif_out_many(n, out);
        self.prof_out(prof);
    }

    /// EE-started VU1 microprogram (CTC2 to CMSAR1): runs `devices.vu1`
    /// synchronously from byte address `pc` to its E-bit end and forwards
    /// XGKICK output to the GIF. Stops are recorded in `vif1.vu_stop`.
    pub fn start_vu1(&mut self, pc: u32) {
        let prof = self.prof_in(crate::profile::Cat::VifVu1);
        let mut out = Vec::new();
        self.vif1.start_vu1_direct(&mut self.vu1, pc, &mut out);
        self.vif_out_many(1, out);
        self.gs_events();
        self.prof_out(prof);
    }

    /// [`Devices::vif_out`] with the GIF qwords sent in one piece.
    fn vif_out_many(&mut self, n: usize, out: Vec<crate::vif::VifOut>) {
        let qs: Vec<[u8; 16]> = out
            .into_iter()
            .map(|crate::vif::VifOut::Gif(q)| q)
            .collect();
        self.gif_many(&qs);
        if std::mem::take(&mut self.unit(n).0.irq) {
            self.irq_causes |= 1 << INTC_VIF[n];
        }
    }

    /// Frozen pre-speed-up [`Devices::sink`]: one qword at a time (oracle).
    fn sink_reference(&mut self, ch: usize, mem: &[u8], addr: u32, qwc: u32) -> u32 {
        let vif = Self::vif_of(ch);
        let mut taken = qwc;
        for i in 0..qwc {
            let q = self.dma_qword(mem, addr.wrapping_add(16 * i));
            if let Some(n) = vif {
                let vf = self.vif_ref(n);
                if vf.stalled() && vf.held.len() + 4 > 4 * VIF_FIFO_QW[n] {
                    taken = i;
                    break;
                }
            }
            self.dma_qwords[ch] += 1;
            match ch {
                DMA_GIF => self.gif(q),
                _ => {
                    if let Some(n) = vif {
                        self.vif_words_reference(n, &q);
                    }
                }
            }
        }
        if ch == DMA_GIF || vif.is_some() {
            self.gs_events();
        }
        taken
    }

    /// One qword into the GIF (PATH3 from channel 2, PATH2 from VIF1);
    /// reference path.
    fn gif(&mut self, q: [u8; 16]) {
        self.gif_front.feed(std::slice::from_ref(&q));
        self.gs.gif_qword(&q);
        if self.profile.is_some() {
            self.prof_gs();
        }
        if self.gif_log.len() < MAX_GIF_LOG {
            self.gif_log.push(q);
        }
    }

    /// Feeds little-endian words to VIF `n` (D62); reference path.
    fn vif_words_reference(&mut self, n: usize, bytes: &[u8]) {
        let prof = self.prof_in(crate::profile::Cat::VifVu1);
        let mut out = Vec::new();
        let (vf, vu) = self.unit(n);
        for w in bytes.as_chunks::<4>().0 {
            let w = u32::from_le_bytes(*w);
            vf.word(w, vu, &mut out);
        }
        self.vif_out(n, out);
        self.prof_out(prof);
    }

    /// Sends VIF output to the GIF and its i-bit to the INTC (D63).
    fn vif_out(&mut self, n: usize, out: Vec<crate::vif::VifOut>) {
        for crate::vif::VifOut::Gif(q) in out {
            self.gif(q);
        }
        if std::mem::take(&mut self.unit(n).0.irq) {
            self.irq_causes |= 1 << INTC_VIF[n];
        }
    }

    /// Whether PATH3 (GIF DMA) is masked by VIF1 MSKPATH3 or GIF_MODE.M3R.
    fn path3_masked(&self) -> bool {
        self.vif1.mask_path3 || self.reg(GIF_MODE, 4) & 1 != 0
    }

    /// Runs a GIF DMA held by the PATH3 mask once the mask is gone (D63).
    fn path3_check(&mut self, mem: &[u8]) {
        if self.path3_held && !self.path3_masked() {
            self.path3_held = false;
            self.run_dma(DMA_GIF, mem);
        }
    }

    /// VIF register writes (D63): FBRST reset/STC, ERR, MARK; the other
    /// registers are read-only.
    fn vif_reg_write(&mut self, n: usize, mem: &[u8], off: u32, v: u32) {
        match off {
            0x10 => {
                if v & crate::vif::FBRST_RST != 0 {
                    self.unit(n).0.reset();
                    self.vif_dma_suspended[n] = None;
                }
                if v & crate::vif::FBRST_STC != 0 {
                    let prof = self.prof_in(crate::profile::Cat::VifVu1);
                    let mut out = Vec::new();
                    let (vf, vu) = self.unit(n);
                    vf.resume(vu, &mut out);
                    self.vif_out(n, out);
                    self.prof_out(prof);
                    self.gs_events();
                    if !self.vif_ref(n).stalled() && self.vif_dma_suspended[n].is_some() {
                        self.run_dma(n, mem);
                    }
                }
            }
            0x20 => self.unit(n).0.err = v & 7,
            0x30 => {
                let vf = self.unit(n).0;
                vf.mark = v as u16;
                vf.mark_flag = false;
            }
            _ => {}
        }
        self.vif_mirror(n);
        self.path3_check(mem);
    }

    /// Mirrors the state of VIF `n` into its EE-visible registers (D62).
    fn vif_mirror(&mut self, n: usize) {
        let base = [VIF0_REGS, VIF1_REGS][n];
        for (off, v) in self.vif_ref(n).registers() {
            self.set_reg(base + off, 4, v as u64);
        }
        let vu = if n == 0 { &self.vu0 } else { &self.vu1 };
        let (itop, top) = (vu.itop, vu.top);
        self.set_reg(base + 0xD0, 4, itop as u64);
        self.set_reg(base + 0xE0, 4, top as u64);
    }

    /// Moves GS SIGNAL/FINISH events into CSR and the pending INTC set.
    fn gs_events(&mut self) {
        let ev = self.gif_front.take_events();
        if ev != 0 {
            let csr = self.reg(GS_CSR, 8);
            self.set_reg(GS_CSR, 8, csr | ev);
            self.gs_irq |= ev;
        }
    }

    /// Runs a started source-chain/normal DMA transfer to completion.
    fn run_dma(&mut self, ch: usize, mem: &[u8]) {
        let prof = self.prof_in(crate::profile::Cat::DmaOther);
        self.run_dma_inner(ch, mem);
        self.prof_out(prof);
    }

    fn run_dma_inner(&mut self, ch: usize, mem: &[u8]) {
        let base = DMA_CHANNELS[ch];
        let mut chcr = self.reg(base, 4) as u32;
        let (mut madr, mut qwc) = (
            self.reg(base + 0x10, 4) as u32,
            self.reg(base + 0x20, 4) as u32 & 0xFFFF,
        );
        let mut tadr = self.reg(base + 0x30, 4) as u32;
        if ch == DMA_GIF && self.path3_masked() {
            self.path3_held = true;
            return;
        }
        // A resumed VIF1 transfer (D63): the open tag's end flag + calls.
        let vif = Self::vif_of(ch);
        let (mut open_end, mut asr) = match vif {
            Some(n) => self.vif_dma_suspended[n].take().unwrap_or_default(),
            None => (false, Vec::new()),
        };
        if qwc > 0 {
            let n = self.sink(ch, mem, madr, qwc);
            madr = madr.wrapping_add(16 * n);
            qwc -= n;
        }
        let chain = (chcr >> 2) & 3 == 1;
        if qwc == 0 && chain && !open_end {
            // Source chain mode: follow DMA tags (qwc 0..15, id 28..30,
            // irq 31, addr 32..62).
            for _ in 0..MAX_TAGS {
                let t = u64::from_le_bytes(self.dma_qword(mem, tadr)[..8].try_into().unwrap());
                let (n, id, irq) = ((t & 0xFFFF) as u32, (t >> 28) & 7, (t >> 31) & 1 == 1);
                let addr = ((t >> 32) & 0xFFFF_FFFF) as u32;
                // CHCR bits 16..32 mirror the last tag read (dma/dmac/tagintr).
                chcr = chcr & 0xFFFF | (t as u32 & 0xFFFF_0000);
                let after = tadr.wrapping_add(16);
                let (data, next, end) = match id {
                    0 => (addr, after, true),                        // refe
                    1 => (after, after.wrapping_add(16 * n), false), // cnt
                    2 => (after, addr, false),                       // next
                    3 | 4 => (addr, after, false),                   // ref, refs
                    5 => {
                        // call: remember the qword after the data
                        if asr.len() < 2 {
                            asr.push(after.wrapping_add(16 * n));
                        }
                        (after, addr, false)
                    }
                    6 => match asr.pop() {
                        Some(r) => (after, r, false),
                        None => (after, after, true),
                    }, // ret
                    _ => (after, tadr, true), // end: TADR stays on the tag
                };
                if let (Some(n), true) = (vif, chcr & CHCR_TTE != 0) {
                    let q = self.dma_qword(mem, tadr);
                    self.vif_words(n, &q[8..]);
                }
                let stop = end || (irq && chcr & CHCR_TIE != 0);
                tadr = next;
                let taken = self.sink(ch, mem, data, n);
                madr = data.wrapping_add(16 * taken);
                qwc = n - taken;
                open_end = stop;
                if stop || taken < n {
                    break;
                }
            }
        }
        if let Some(n) =
            vif.filter(|&n| self.vif_ref(n).stalled() && (qwc > 0 || (chain && !open_end)))
        {
            // Suspended by an i-bit stall: STR stays set, no DMA end (D63).
            self.vif_dma_suspended[n] = Some((open_end, asr));
            self.set_reg(base + 0x10, 4, madr as u64);
            self.set_reg(base + 0x20, 4, qwc as u64);
            self.set_reg(base + 0x30, 4, tadr as u64);
            self.vif_mirror(n);
            return;
        }
        self.set_reg(base + 0x10, 4, madr as u64);
        self.set_reg(base + 0x20, 4, qwc as u64);
        self.set_reg(base + 0x30, 4, tadr as u64);
        self.set_reg(base, 4, (chcr & !CHCR_STR) as u64);
        let stat = self.reg(D_STAT, 4) as u32;
        self.set_reg(D_STAT, 4, (stat | 1 << ch) as u64);
        self.dma_irq |= 1 << ch;
        self.dma_transfers[ch] += 1;
        if let Some(n) = vif {
            self.vif_mirror(n);
            self.path3_check(mem);
        }
    }
}

impl Devices {
    /// VSync start (D44): GS CSR VSINT set, FIELD toggled.
    pub fn vsync(&mut self) {
        let csr = self.reg(GS_CSR, 8);
        self.set_reg(GS_CSR, 8, (csr | GS_CSR_VSINT) ^ GS_CSR_FIELD);
    }

    /// Sets or clears the D_STAT interrupt mask bit (CIM, bit 16 + `ch`) of a
    /// DMA channel, as the kernel's `_EnableDmac` / `_DisableDmac` do (D55).
    pub fn set_dmac_mask(&mut self, ch: u32, on: bool) {
        if ch < 16 {
            let s = self.reg(D_STAT, 4) as u32;
            let bit = 1 << (16 + ch);
            self.set_reg(D_STAT, 4, (if on { s | bit } else { s & !bit }) as u64);
        }
    }

    /// Whether channel `ch`'s DMA-end interrupt is unmasked (D_STAT CIM).
    pub fn dmac_enabled(&self, ch: u32) -> bool {
        ch < 16 && self.reg(D_STAT, 4) as u32 & 1 << (16 + ch) != 0
    }

    /// Acknowledges channel `ch`'s DMA-end status (clears D_STAT CIS), as
    /// the kernel's DMAC interrupt handler does after calling the handlers.
    pub fn ack_dma(&mut self, ch: u32) {
        if ch < 16 {
            let s = self.reg(D_STAT, 4) as u32;
            self.set_reg(D_STAT, 4, (s & !(1 << ch)) as u64);
        }
    }

    /// Advances the timers to `clock` and moves their raised causes into
    /// `irq_causes` (D64).
    pub fn sync_timers(&mut self, clock: u64) {
        self.clock = self.clock.max(clock);
        self.timers.sync(self.clock);
        self.irq_causes |= std::mem::take(&mut self.timers.irq);
    }

    /// Raises INTC cause `cause` in I_STAT.
    pub fn raise(&mut self, cause: u32) {
        let s = self.reg(I_STAT, 4);
        self.set_reg(I_STAT, 4, s | 1 << cause);
    }

    /// The frame currently shown (from PMODE / DISPFB / DISPLAY), if any, at
    /// the GS internal resolution (D79).
    /// Waits for the GS thread (D110 sync point).
    pub fn frame(&self) -> Option<pc_port_gpu_ps2::Frame> {
        let (pmode, dispfb, display) = self.display_regs();
        self.gs.lock().snapshot_scaled(pmode, dispfb, display)
    }

    /// [`Devices::frame`] taken at the current GS queue position without
    /// waiting (D110): the display registers are read now, the GS state is
    /// the one after everything submitted so far, the picture comes from the
    /// GS thread when it gets there. Byte-identical to `frame()` now.
    pub fn request_frame(&mut self) -> FrameTicket {
        let (pmode, dispfb, display) = self.display_regs();
        self.gs
            .request(move |gs| gs.snapshot_scaled(pmode, dispfb, display))
    }

    /// PMODE, DISPFB1/2, DISPLAY1/2.
    fn display_regs(&self) -> (u64, [u64; 2], [u64; 2]) {
        (
            self.reg(GS_PMODE, 8),
            [self.reg(GS_DISPFB1, 8), self.reg(GS_DISPFB2, 8)],
            [self.reg(GS_DISPLAY1, 8), self.reg(GS_DISPLAY2, 8)],
        )
    }
}

impl Bus for Devices {
    fn read(&mut self, mem: &mut [u8], addr: u32, n: u32) -> Option<u64> {
        if (SCRATCHPAD..SCRATCHPAD + SCRATCHPAD_SIZE).contains(&addr) {
            let o = (addr - SCRATCHPAD) as usize;
            return Some((0..n as usize).fold(0, |v, i| {
                v | (self.scratchpad[(o + i) % SCRATCHPAD_SIZE as usize] as u64) << (8 * i)
            }));
        }
        let a = device_addr(addr)?;
        if let Some(w) = vu_window(a) {
            return Some(self.vu_read(w, n));
        }
        if (VIF0_FIFO..VIF0_FIFO + 16).contains(&a) || (VIF1_FIFO..VIF1_FIFO + 16).contains(&a) {
            return Some(0);
        }
        if let Some(v) = self.ipu_read(mem, a, n) {
            return Some(v);
        }
        if a & !3 == GIF_STAT {
            let v = (self.reg(GIF_MODE, 4) as u32 & 1) | (self.vif1.mask_path3 as u32) << 1;
            return Some((v as u64 >> (8 * (a & 3))) & (u64::MAX >> (64 - 8 * n.min(8))));
        }
        if let Some((t, r)) = crate::timers::decode(a & !3) {
            let v = self.timers.read(t, r, self.clock) as u64;
            self.irq_causes |= std::mem::take(&mut self.timers.irq);
            return Some(v >> (8 * (a & 3)) & (u64::MAX >> (64 - 8 * n.min(8))));
        }
        if (GS_SIGLBLID..GS_SIGLBLID + 8).contains(&a) {
            let sh = 8 * (a - GS_SIGLBLID);
            return Some(self.gif_front.siglblid >> sh & (u64::MAX >> (64 - 8 * n.min(8))));
        }
        Some(self.reg(a, n))
    }

    fn write(&mut self, mem: &mut [u8], addr: u32, n: u32, v: u64) -> bool {
        if (SCRATCHPAD..SCRATCHPAD + SCRATCHPAD_SIZE).contains(&addr) {
            let o = (addr - SCRATCHPAD) as usize;
            for i in 0..n as usize {
                self.scratchpad[(o + i) % SCRATCHPAD_SIZE as usize] = (v >> (8 * i)) as u8;
            }
            return true;
        }
        let Some(a) = device_addr(addr) else {
            return false;
        };
        if let Some(w) = vu_window(a) {
            self.vu_write(w, n, v);
            return true;
        }
        for (i, fifo) in [VIF0_FIFO, VIF1_FIFO].into_iter().enumerate() {
            if (fifo..fifo + 16).contains(&a) {
                // An SQ arrives as two 8-byte writes, low half first (D63).
                self.vif_words(i, &v.to_le_bytes()[..n.min(8) as usize]);
                self.gs_events();
                self.vif_mirror(i);
                self.path3_check(mem);
                return true;
            }
        }
        if self.ipu_write(mem, a, n, v) {
            return true;
        }
        if let Some((t, r)) = crate::timers::decode(a) {
            self.timers.write(t, r, v as u32, self.clock);
            self.irq_causes |= std::mem::take(&mut self.timers.irq);
            return true;
        }
        for (i, regs) in [VIF0_REGS, VIF1_REGS].into_iter().enumerate() {
            if (regs..regs + 0x180).contains(&a) && n >= 4 {
                self.vif_reg_write(i, mem, a - regs, v as u32);
                return true;
            }
        }
        match a {
            // Status registers: low 16 bits write-1-to-clear, high 16 toggle.
            D_STAT | I_STAT => {
                let old = self.reg(a, 4) as u32;
                let w = v as u32;
                let new = (old & !(w & 0xFFFF)) ^ (w & 0xFFFF_0000);
                self.set_reg(a, 4, new as u64);
            }
            GS_CSR => {
                let old = self.reg(a, 8);
                self.set_reg(a, 8, old & !(v & 0x1F));
            }
            GS_SIGLBLID => {
                let m = u64::MAX >> (64 - 8 * n.min(8));
                self.gif_front.siglblid = (self.gif_front.siglblid & !m) | (v & m);
            }
            I_MASK => {
                let old = self.reg(a, 4) as u32;
                self.set_reg(a, 4, (old ^ v as u32) as u64);
            }
            GIF_MODE => {
                self.set_reg(a, n, v);
                self.path3_check(mem);
            }
            spr::D_SQWC => self.set_reg(a, 4, v & spr::SQWC_MASK as u64),
            _ => {
                if n == 4 {
                    // Scratchpad DMA channel registers filter some bits.
                    if let Some(ch) =
                        (8..10).find(|&c| (DMA_CHANNELS[c]..DMA_CHANNELS[c] + 0x100).contains(&a))
                    {
                        let f = spr::filter_write(ch, a - DMA_CHANNELS[ch], v as u32);
                        self.set_reg(a, 4, f as u64);
                        if a == DMA_CHANNELS[ch] && f & CHCR_STR != 0 {
                            self.run_spr_dma(ch, mem);
                        }
                        return true;
                    }
                }
                self.set_reg(a, n, v);
                if let Some(ch) = DMA_CHANNELS.iter().position(|&b| b == a) {
                    if v as u32 & CHCR_STR != 0 {
                        self.run_dma(ch, mem);
                    }
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_q(mem: &mut [u8], at: usize, lo: u64, hi: u64) {
        mem[at..at + 8].copy_from_slice(&lo.to_le_bytes());
        mem[at + 8..at + 16].copy_from_slice(&hi.to_le_bytes());
    }

    #[test]
    fn gif_normal_dma_completes_and_logs() {
        let mut d = Devices::default();
        let mut mem = vec![0u8; 1 << 16];
        put_q(&mut mem, 0x100, 1, 2);
        put_q(&mut mem, 0x110, 3, 4);
        let gif = DMA_CHANNELS[DMA_GIF];
        assert!(d.write(&mut mem, gif + 0x10, 4, 0x100)); // MADR
        d.write(&mut mem, gif + 0x20, 4, 2); // QWC
        d.write(&mut mem, gif, 4, 0x101); // CHCR: STR | DIR, normal mode
        assert_eq!(d.read(&mut mem, gif, 4), Some(0x001)); // STR cleared
        assert_eq!(d.gif_log.len(), 2);
        assert_eq!(d.gif_log[1][..8], 3u64.to_le_bytes());
        assert_eq!(d.read(&mut mem, D_STAT, 4), Some(1 << 2));
        d.write(&mut mem, D_STAT, 4, 1 << 2); // write 1 to clear
        assert_eq!(d.read(&mut mem, D_STAT, 4), Some(0));
        // kseg1 view of the same register and RAM addresses outside devices.
        assert_eq!(d.read(&mut mem, 0xB000_A000, 4), Some(0x001));
        assert_eq!(d.read(&mut mem, 0x0010_0000, 4), None);
    }

    #[test]
    fn gif_chain_dma_follows_cnt_then_end() {
        let mut d = Devices::default();
        let mut mem = vec![0u8; 1 << 16];
        // tag cnt (id 1), qwc 1 at 0x200; data at 0x210; tag end (id 7), qwc 1 at 0x220.
        put_q(&mut mem, 0x200, 1 | 1 << 28, 0);
        put_q(&mut mem, 0x210, 0xAA, 0);
        put_q(&mut mem, 0x220, 1 | 7 << 28, 0);
        put_q(&mut mem, 0x230, 0xBB, 0);
        let gif = DMA_CHANNELS[DMA_GIF];
        d.write(&mut mem, gif + 0x30, 4, 0x200); // TADR
        d.write(&mut mem, gif, 4, 0x105); // STR | chain mode | DIR
        let got: Vec<u8> = d.gif_log.iter().map(|q| q[0]).collect();
        assert_eq!(got, [0xAA, 0xBB]);
        assert_eq!(d.dma_transfers[DMA_GIF], 1);
    }

    /// GIF DMA feeds the GS: an A+D packet that sets up a frame and draws a
    /// sprite; the displayed frame (PMODE/DISPFB/DISPLAY written through
    /// the bus) shows it.
    #[test]
    fn gif_dma_draws_into_the_displayed_frame() {
        let mut d = Devices::default();
        let mut mem = vec![0u8; 1 << 16];
        let writes: [(u64, u64); 5] = [
            (0x4C, 1 << 16),                   // FRAME_1: FBW 1 (64 px), PSMCT32
            (0x40, 63 << 16 | 31 << 48),       // SCISSOR_1
            (0x00, 6),                         // PRIM sprite
            (0x01, 0x00FF_00FF),               // RGBAQ magenta
            (0x05, (8 << 4) | (4 << 4) << 16), // XYZ2 (8, 4)
        ];
        put_q(&mut mem, 0x400, 6 | 1 << 15 | 1 << 60, 0xE); // GIFtag: 6 loops of A+D
        for (i, (r, v)) in writes.iter().enumerate() {
            put_q(&mut mem, 0x410 + 16 * i, *v, *r);
        }
        put_q(&mut mem, 0x460, (16 << 4) | (8 << 4) << 16, 0x05); // XYZ2 (16, 8)
        let gif = DMA_CHANNELS[DMA_GIF];
        d.write(&mut mem, gif + 0x10, 4, 0x400);
        d.write(&mut mem, gif + 0x20, 4, 7);
        d.write(&mut mem, gif, 4, 0x101);
        assert_eq!(d.gs.lock().prims_drawn, 1);
        d.write(&mut mem, GS_PMODE, 8, 1);
        d.write(&mut mem, GS_DISPFB1, 8, 1 << 9); // FBW 1
        d.write(&mut mem, GS_DISPLAY1, 8, 63u64 << 32 | 31u64 << 44); // 64 × 32
        let f = d.frame().unwrap();
        assert_eq!((f.width, f.height), (64, 32));
        let at = |x: usize, y: usize| &f.rgba[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
        assert_eq!(at(8, 4), &[0xFF, 0, 0xFF, 255]);
        assert_eq!(at(15, 7), &[0xFF, 0, 0xFF, 255]);
        assert_eq!(at(16, 8), &[0, 0, 0, 255]);
    }

    /// SIGNAL / LABEL / FINISH in a GIF packet (D48): CSR event bits,
    /// SIGLBLID with masked ID updates, the pending INTC event, and CSR
    /// write-1-to-clear.
    #[test]
    fn gif_signal_finish_label_update_csr_and_siglblid() {
        let mut d = Devices::default();
        let mut mem = vec![0u8; 1 << 16];
        d.write(&mut mem, GS_SIGLBLID, 8, 0x5555_5555_AAAA_AAAA);
        put_q(&mut mem, 0x400, 3 | 1 << 15 | 1 << 60, 0xE); // 3 × A+D
        put_q(&mut mem, 0x410, 0x0000_FFFF_0000_1234, 0x60); // SIGNAL id 0x1234, mask 0xFFFF
        put_q(&mut mem, 0x420, 0xFF00_0000_0000_0000, 0x62); // LABEL id 0, mask 0xFF000000
        put_q(&mut mem, 0x430, 0, 0x61); // FINISH
        let gif = DMA_CHANNELS[DMA_GIF];
        d.write(&mut mem, gif + 0x10, 4, 0x400);
        d.write(&mut mem, gif + 0x20, 4, 4);
        d.write(&mut mem, gif, 4, 0x101);
        assert_eq!(d.read(&mut mem, GS_CSR, 8), Some(3));
        assert_eq!(d.gs_irq, 3);
        assert_eq!(d.read(&mut mem, GS_SIGLBLID, 4), Some(0xAAAA_1234));
        assert_eq!(d.read(&mut mem, GS_SIGLBLID + 4, 4), Some(0x0055_5555));
        assert_eq!(
            d.read(&mut mem, GS_SIGLBLID, 8),
            Some(0x0055_5555_AAAA_1234)
        );
        d.write(&mut mem, GS_CSR, 8, 1); // clear SIGNAL only
        assert_eq!(d.read(&mut mem, GS_CSR, 8), Some(2));
        d.write(&mut mem, GS_SIGLBLID, 4, 7); // 32-bit write keeps LBLID
        assert_eq!(
            d.read(&mut mem, GS_SIGLBLID, 8),
            Some(0x0055_5555_0000_0007)
        );
    }

    #[test]
    fn scratchpad_is_separate_memory() {
        let mut d = Devices::default();
        let mut mem = vec![0u8; 1 << 16];
        assert!(d.write(&mut mem, 0x7000_0010, 4, 0xDEAD_BEEF));
        assert_eq!(d.read(&mut mem, 0x7000_0010, 4), Some(0xDEAD_BEEF));
        assert!(mem.iter().all(|&b| b == 0)); // RAM untouched
    }

    #[test]
    fn vu1_data_window_maps_to_vu1_data() {
        let mut d = Devices::default();
        let mut mem = vec![0u8; 1 << 16];
        assert!(d.write(&mut mem, 0x1100_C010, 4, 0xDEAD_BEEF));
        assert!(d.write(&mut mem, 0x1100_C018, 8, 0x0123_4567_89AB_CDEF));
        assert_eq!(d.vu1.data[0x10..0x14], 0xDEAD_BEEFu32.to_le_bytes());
        assert_eq!(
            d.vu1.data[0x18..0x20],
            0x0123_4567_89AB_CDEFu64.to_le_bytes()
        );
        assert_eq!(d.read(&mut mem, 0x1100_C010, 4), Some(0xDEAD_BEEF));
        assert_eq!(
            d.read(&mut mem, 0x1100_C018, 8),
            Some(0x0123_4567_89AB_CDEF)
        );
        assert_eq!(d.read(&mut mem, 0x1100_C011, 1), Some(0xBE));
        assert_eq!(d.read(&mut mem, 0x1100_C012, 2), Some(0xDEAD));
    }

    #[test]
    fn vu1_micro_window_feeds_fetch() {
        let mut d = Devices::default();
        let mut mem = vec![0u8; 1 << 16];
        // lower = low word, upper = high word of one 8-byte store.
        assert!(d.write(&mut mem, 0x1100_8000, 8, 0x2222_2222_1111_1111));
        assert_eq!(d.vu1.fetch(0), (0x1111_1111, 0x2222_2222));
        assert!(d.write(&mut mem, 0x1100_8008, 4, 0x3333_3333));
        assert_eq!(d.vu1.fetch(8).0, 0x3333_3333);
        assert_eq!(
            d.read(&mut mem, 0x1100_8000, 8),
            Some(0x2222_2222_1111_1111)
        );
        assert!(d.vu1.data.iter().all(|&b| b == 0));
    }

    #[test]
    fn vu0_and_vu1_memories_are_separate() {
        let mut d = Devices::default();
        let mut mem = vec![0u8; 1 << 16];
        d.write(&mut mem, 0x1100_4000, 4, 0xAABB_CCDD);
        assert_eq!(d.vu0.data[..4], 0xAABB_CCDDu32.to_le_bytes());
        assert!(d.vu1.data.iter().all(|&b| b == 0));
        d.write(&mut mem, 0x1100_C000, 4, 0x1122_3344);
        assert_eq!(d.read(&mut mem, 0x1100_4000, 4), Some(0xAABB_CCDD));
        d.write(&mut mem, 0x1100_0000, 4, 0x5566_7788);
        assert_eq!(d.vu0.micro[..4], 0x5566_7788u32.to_le_bytes());
        assert!(d.vu0.data[4..].iter().all(|&b| b == 0));
        assert!(d.vu1.micro.iter().all(|&b| b == 0));
        d.write(&mut mem, 0x1100_8000, 4, 0x99);
        assert_eq!(d.read(&mut mem, 0x1100_0000, 4), Some(0x5566_7788));
    }

    #[test]
    fn vu_window_edges_and_gaps() {
        let mut d = Devices::default();
        let mut mem = vec![0u8; 1 << 16];
        for (last, first_after) in [
            (0x1100_0FFFu32, 0x1100_1000u32),
            (0x1100_4FFF, 0x1100_5000),
            (0x1100_BFFF, 0x1100_C000),
        ] {
            d.write(&mut mem, last, 1, 0x5A);
            assert_eq!(d.read(&mut mem, last, 1), Some(0x5A));
            // The byte after is a different memory / gap, not a wrap.
            assert_ne!(d.read(&mut mem, first_after, 1), Some(0x5A));
        }
        assert_eq!(d.vu0.micro[0xFFF], 0x5A);
        assert_eq!(d.vu0.data[0xFFF], 0x5A);
        assert_eq!(d.vu1.micro[0x3FFF], 0x5A);
        assert_eq!(d.vu1.data[0], 0);
        d.write(&mut mem, 0x1100_FFFF, 1, 0x77);
        assert_eq!(d.vu1.data[0x3FFF], 0x77);
        assert_eq!(d.read(&mut mem, 0x1100_FFFF, 1), Some(0x77));
        // Gaps behave as sparse registers and leave the VU memories alone.
        d.write(&mut mem, 0x1100_1000, 4, 0xCAFE_F00D);
        assert_eq!(d.read(&mut mem, 0x1100_1000, 4), Some(0xCAFE_F00D));
        assert_eq!(d.vu0.micro[0], 0);
        d.write(&mut mem, 0x1100_5000, 4, 0x1234);
        assert_eq!(d.read(&mut mem, 0x1100_5000, 4), Some(0x1234));
        assert_eq!(d.vu0.data[0], 0);
        assert_eq!(d.vu1.micro[0], 0);
    }

    #[test]
    fn vu_memories_reachable_through_kseg1_and_qword_halves() {
        let mut d = Devices::default();
        let mut mem = vec![0u8; 1 << 16];
        // SQ/LQ reach the Bus as two 8-byte accesses (arch-mips interp.rs).
        let (lo, hi) = (0x0123_4567_89AB_CDEFu64, 0xFEDC_BA98_7654_3210u64);
        assert!(d.write(&mut mem, 0xB100_C020, 8, lo));
        assert!(d.write(&mut mem, 0xB100_C028, 8, hi));
        assert_eq!(d.read(&mut mem, 0x1100_C020, 8), Some(lo));
        assert_eq!(d.read(&mut mem, 0xB100_C028, 8), Some(hi));
        assert_eq!(d.vu1.data_read(0x20, 16), (hi as u128) << 64 | lo as u128);
        assert!(d.write(&mut mem, 0xB100_8000, 8, 7 | 9 << 32));
        assert_eq!(d.vu1.fetch(0), (7, 9));
    }
}
