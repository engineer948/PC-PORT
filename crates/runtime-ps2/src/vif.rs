// SPDX-License-Identifier: GPL-3.0-or-later
//! VIF1 (DECISIONS D62, D63): VIFcode state machine on a stream of 32-bit
//! words from DMA channel 1 or the FIFO window. MPG loads VU1 micro memory,
//! MSCAL/MSCALF/MSCNT run VU1 at once to its end (instant model), UNPACK
//! writes VU1 data memory, DIRECT/DIRECTHL and XGKICK pass qwords to the
//! GIF. A VIFcode with the i-bit stalls the VIF until FBRST.STC (D63).
//!
//! Codes and register semantics are from memory of public PS2 hardware
//! descriptions, UNVERIFIED (LESSONS "Unverified assumptions").

use pc_port_arch_vu::{Stop, Vu};
use std::collections::VecDeque;

/// Maximum pairs a microprogram started by VIF1 may run (instant model).
pub const VU1_STEP_BUDGET: u64 = 1 << 20;
/// Words kept while the VIF is stalled (D63); more are dropped and counted.
pub const MAX_HELD: usize = 4096;

/// STAT bits (D63, UNVERIFIED).
pub const STAT_MRK: u32 = 1 << 6;
pub const STAT_DBF: u32 = 1 << 7;
pub const STAT_VIS: u32 = 1 << 10;
pub const STAT_INT: u32 = 1 << 11;
pub const STAT_ER1: u32 = 1 << 13;
/// FBRST bits.
pub const FBRST_RST: u32 = 1 << 0;
pub const FBRST_STC: u32 = 1 << 3;
/// ERR bits: mask the i-bit / treat reserved codes as NOP.
pub const ERR_MII: u32 = 1 << 0;
pub const ERR_ME1: u32 = 1 << 2;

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
    /// UNPACK: `left` data words still due (state in `Vif1::unpack`).
    Unpack { left: u32 },
}

/// An UNPACK in progress (D63).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
struct Unpack {
    /// Components per element (1..=4).
    comps: u8,
    /// Bits per component: 32, 16, 8, or 5 for V4-5.
    width: u8,
    masked: bool,
    usn: bool,
    /// First qword (ADDR, plus TOPS with FLG).
    addr: u32,
    /// Qwords to write / written.
    num: u32,
    n: u32,
    /// Data bytes not yet consumed by an element.
    bytes: VecDeque<u8>,
}

impl Unpack {
    fn elem_bytes(&self) -> usize {
        if self.width == 5 {
            2
        } else {
            self.comps as usize * self.width as usize / 8
        }
    }
}

/// One UNPACK element from exactly `elem_bytes()` bytes: the same values
/// as `Vif1::unpack_element` takes from the byte queue.
fn element_from(u: &Unpack, b: &[u8]) -> [u32; 4] {
    let le = |b: &[u8]| b.iter().rev().fold(0u32, |v, &x| v << 8 | x as u32);
    if u.width == 5 {
        let h = le(&b[..2]);
        return [
            (h & 0x1F) << 3,
            ((h >> 5) & 0x1F) << 3,
            ((h >> 10) & 0x1F) << 3,
            ((h >> 15) & 1) << 7,
        ];
    }
    let k = u.width as usize / 8;
    let mut c = [0u32; 4];
    for (i, x) in c.iter_mut().take(u.comps as usize).enumerate() {
        let v = le(&b[i * k..i * k + k]);
        *x = match (u.width, u.usn) {
            (16, false) => v as u16 as i16 as i32 as u32,
            (8, false) => v as u8 as i8 as i32 as u32,
            _ => v,
        };
    }
    match u.comps {
        1 => [c[0]; 4],
        2 => [c[0], c[1], c[0], c[1]],
        _ => c,
    }
}

/// Something the VIF wants done outside itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VifOut {
    /// A qword for the GIF (PATH2 from DIRECT, PATH1 from XGKICK).
    Gif([u8; 16]),
}

/// VIF1 state (D62, D63).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Vif1 {
    /// This is VIF0 (no DIRECT/MSKPATH3/BASE/OFFSET, drives VU0).
    pub is0: bool,
    pending: Pending,
    /// Partial qword of DIRECT data.
    buf: Vec<u8>,
    unpack: Unpack,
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
    /// ERR register (MII, ME0, ME1).
    pub err: u32,
    /// STAT.MRK: set by the MARK code, cleared by a MARK register write.
    pub mark_flag: bool,
    /// STAT.INT: an i-bit interrupt happened (cleared by FBRST.STC).
    pub int_flag: bool,
    /// STAT.VIS: stalled after an i-bit command until FBRST.STC.
    pub int_stall: bool,
    /// The current command carries the i-bit (fires when it finishes).
    ibit: bool,
    /// Set when an i-bit fired; taken by the device layer (INTC cause 5).
    pub irq: bool,
    /// Words that arrived while stalled, replayed on FBRST.STC.
    pub held: VecDeque<u32>,
    /// Last VIFcode.
    pub code: u32,
    /// Set when an unsupported VIFcode stopped the VIF (the code word).
    pub stopped: Option<u32>,
    /// Words dropped after a stop (or beyond [`MAX_HELD`]).
    pub dropped: u64,
    /// Last VU1 run that did not end with its E bit.
    pub vu_stop: Option<Stop>,
    /// Microprograms started (MSCAL/MSCALF/MSCNT).
    pub vu_runs: u64,
    /// Pair budget of one microprogram run (0 = [`VU1_STEP_BUDGET`]).
    pub vu_budget: u64,
    /// Frozen reference paths (test oracle): [`Vif1::words`] feeds word by
    /// word and VU1 runs on `Vu::run_reference`.
    reference: bool,
}

impl Vif1 {
    /// A VIF0 (power-on state).
    pub fn new_vif0() -> Self {
        Vif1 {
            is0: true,
            ..Vif1::default()
        }
    }

    /// Feeds one word. VU1 is started/continued through `vu`; GIF qwords
    /// are pushed to `out`. While stalled (i-bit) the word is held.
    pub fn word(&mut self, w: u32, vu: &mut Vu, out: &mut Vec<VifOut>) {
        if self.stopped.is_some() {
            self.dropped += 1;
            return;
        }
        if self.int_stall {
            if self.held.len() < MAX_HELD {
                self.held.push_back(w);
            } else {
                self.dropped += 1;
            }
            return;
        }
        match self.pending {
            Pending::Code => self.command(w, vu, out),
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
            Pending::Unpack { left } => {
                self.unpack.bytes.extend(w.to_le_bytes());
                self.unpack_run(vu);
                if left > 1 {
                    self.pending = Pending::Unpack { left: left - 1 };
                } else {
                    // Data complete: padding bytes are dropped.
                    self.unpack.bytes.clear();
                    self.pending = Pending::Code;
                }
            }
        }
        self.finish_ibit();
    }

    /// Selects the frozen reference paths (see [`Vif1::reference`]).
    pub fn set_reference(&mut self, on: bool) {
        self.reference = on;
    }

    /// Feeds little-endian words like [`Vif1::word`] for each, with bulk
    /// handling of UNPACK and MPG data. Stops right after a word that
    /// stalls the VIF (i-bit) and returns how many words it consumed; the
    /// caller decides what happens to the rest (held or left in memory).
    pub fn words(&mut self, ws: &[[u8; 4]], vu: &mut Vu, out: &mut Vec<VifOut>) -> usize {
        let mut i = 0;
        while i < ws.len() {
            if self.int_stall {
                return i;
            }
            if self.reference || self.stopped.is_some() {
                self.word(u32::from_le_bytes(ws[i]), vu, out);
                i += 1;
                continue;
            }
            match self.pending {
                Pending::Unpack { left } => {
                    let k = (left as usize).min(ws.len() - i);
                    self.unpack_bulk(ws[i..i + k].as_flattened(), vu);
                    i += k;
                    if left as usize > k {
                        self.pending = Pending::Unpack {
                            left: left - k as u32,
                        };
                    } else {
                        // Data complete: padding bytes are dropped.
                        self.unpack.bytes.clear();
                        self.pending = Pending::Code;
                    }
                    self.finish_ibit();
                }
                Pending::Mpg { mut addr, left } => {
                    let k = (left as usize).min(ws.len() - i);
                    let m = vu.micro.len() as u32 - 1;
                    for w in &ws[i..i + k] {
                        // `addr` is word aligned: a word never wraps.
                        vu.micro[addr as usize..addr as usize + 4].copy_from_slice(w);
                        addr = (addr + 4) & m;
                    }
                    i += k;
                    self.pending = if left as usize > k {
                        Pending::Mpg {
                            addr,
                            left: left - k as u32,
                        }
                    } else {
                        Pending::Code
                    };
                    self.finish_ibit();
                }
                _ => {
                    self.word(u32::from_le_bytes(ws[i]), vu, out);
                    i += 1;
                }
            }
        }
        i
    }

    /// UNPACK data words in bulk: the same writes in the same order as
    /// feeding them one by one (`unpack_run` after each word), elements read
    /// straight from `bytes` instead of through the byte queue.
    fn unpack_bulk(&mut self, bytes: &[u8], vu: &mut Vu) {
        if !self.unpack.bytes.is_empty() {
            // An element straddles the previous transfer: queue path.
            self.unpack.bytes.extend(bytes);
            self.unpack_run(vu);
            return;
        }
        let eb = self.unpack.elem_bytes();
        let mut off = 0;
        while self.unpack.n < self.unpack.num {
            let n = self.unpack.n;
            let data = if self.is_fill(n) {
                None
            } else if bytes.len() - off >= eb {
                let e = element_from(&self.unpack, &bytes[off..off + eb]);
                off += eb;
                Some(e)
            } else {
                break;
            };
            self.unpack_write(vu, n, data);
            self.unpack.n += 1;
        }
        self.unpack.bytes.extend(&bytes[off..]);
    }

    /// An i-bit command that has finished stalls the VIF (D63).
    fn finish_ibit(&mut self) {
        if self.ibit && self.pending == Pending::Code && self.stopped.is_none() {
            self.ibit = false;
            self.int_flag = true;
            self.int_stall = true;
            self.irq = true;
        }
    }

    fn command(&mut self, w: u32, vu: &mut Vu, out: &mut Vec<VifOut>) {
        self.code = w;
        self.ibit = w & 0x8000_0000 != 0 && self.err & ERR_MII == 0;
        let cmd = (w >> 24) & 0x7F;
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
            0x07 => {
                self.mark = imm as u16;
                self.mark_flag = true;
                if self.ibit {
                    // MARK with the i-bit raises the interrupt but does not
                    // stall the VIF (dma/vif/intstall, real PS2).
                    self.ibit = false;
                    self.int_flag = true;
                    self.irq = true;
                }
            }
            0x14 | 0x15 | 0x17 => self.run_vu(vu, (cmd != 0x17).then_some(imm * 8), out),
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
            c @ 0x60..=0x7F if c & 3 != 3 || (c >> 2) & 3 == 3 => {
                self.unpack_start(c, num, imm, vu)
            }
            _ if self.err & ERR_ME1 != 0 => {}
            _ => self.stopped = Some(w),
        }
    }

    /// UNPACK command word: set up the writes and compute the data words.
    fn unpack_start(&mut self, cmd: u32, num: u32, imm: u32, vu: &mut Vu) {
        let (vn, vl) = ((cmd >> 2) & 3, cmd & 3);
        let mut addr = imm & 0x3FF;
        if imm & 0x8000 != 0 {
            addr += self.tops as u32;
        }
        self.unpack = Unpack {
            comps: vn as u8 + 1,
            width: [32, 16, 8, 5][vl as usize],
            masked: cmd & 0x10 != 0,
            usn: imm & 0x4000 != 0,
            addr,
            num: if num == 0 { 256 } else { num },
            n: 0,
            bytes: VecDeque::new(),
        };
        let reads = (0..self.unpack.num).filter(|&n| !self.is_fill(n)).count();
        let words = (reads * self.unpack.elem_bytes()).div_ceil(4) as u32;
        if words == 0 {
            self.unpack_run(vu);
        } else {
            self.pending = Pending::Unpack { left: words };
        }
    }

    /// Effective (CL, WL). WL = 0 acts as an infinite write cycle: writes
    /// go to consecutive qwords and the mask row index is the write number
    /// (capped at 3) — real-PS2 output of dma/vif/stcycl (D93). CL = 0 with
    /// WL > 0 makes every write a filling write.
    fn cycle(&self) -> (u32, u32) {
        (
            self.cl as u32,
            if self.wl == 0 {
                u32::MAX
            } else {
                self.wl as u32
            },
        )
    }

    /// Whether write `n` is a filling write (no element read, D63). The
    /// power-on CYCLE (CL = WL = 0) reads like CL = WL = 1: every write
    /// takes data. Otherwise WL = 0 means only the first CL writes take data
    /// (dma/vif/unpack: STCYCL(1, 0) writes 256 qwords from no data).
    fn is_fill(&self, n: u32) -> bool {
        if self.cl == 0 && self.wl == 0 {
            return false;
        }
        let (cl, wl) = self.cycle();
        cl < wl && n % wl >= cl
    }

    /// Performs every write that the buffered data allows.
    fn unpack_run(&mut self, vu: &mut Vu) {
        while self.unpack.n < self.unpack.num {
            let n = self.unpack.n;
            let data = if self.is_fill(n) {
                None
            } else if self.unpack.bytes.len() >= self.unpack.elem_bytes() {
                Some(self.unpack_element())
            } else {
                return;
            };
            self.unpack_write(vu, n, data);
            self.unpack.n += 1;
        }
    }

    /// Takes one element from the byte buffer: four component values with
    /// the missing ones filled in (S → xxxx, V2 → xyxy, V3 → xyz0).
    fn unpack_element(&mut self) -> [u32; 4] {
        let u = &mut self.unpack;
        let mut take = |k: usize| -> u32 {
            (0..k).fold(0, |v, i| {
                v | (u.bytes.pop_front().unwrap_or(0) as u32) << (8 * i)
            })
        };
        let mut c = [0u32; 4];
        if u.width == 5 {
            let h = take(2);
            c = [
                (h & 0x1F) << 3,
                ((h >> 5) & 0x1F) << 3,
                ((h >> 10) & 0x1F) << 3,
                ((h >> 15) & 1) << 7,
            ];
        } else {
            let (width, usn, comps) = (u.width, u.usn, u.comps as usize);
            for x in c.iter_mut().take(comps) {
                let v = take(width as usize / 8);
                *x = match (width, usn) {
                    (16, false) => v as u16 as i16 as i32 as u32,
                    (8, false) => v as u8 as i8 as i32 as u32,
                    _ => v,
                };
            }
            match comps {
                1 => c = [c[0]; 4],
                2 => c = [c[0], c[1], c[0], c[1]],
                _ => {}
            }
        }
        c
    }

    /// Write `n` of the current UNPACK (`data` None = filling write).
    fn unpack_write(&mut self, vu: &mut Vu, n: u32, data: Option<[u32; 4]>) {
        let (cl, wl) = self.cycle();
        let qw = if cl >= wl { (n / wl) * cl + n % wl } else { n };
        let qmask = (vu.data.len() / 16) as u32 - 1;
        let at = (((self.unpack.addr + qw) & qmask) * 16) as usize;
        let p = (n % wl).min(3) as usize;
        for c in 0..4 {
            let field = if self.unpack.masked {
                (self.mask >> (2 * (4 * p + c))) & 3
            } else {
                0
            };
            let v = match (field, data) {
                (0, Some(d)) => match self.mode {
                    1 => d[c].wrapping_add(self.row[c]),
                    2 => {
                        self.row[c] = self.row[c].wrapping_add(d[c]);
                        self.row[c]
                    }
                    3 => {
                        // Mode 3 (reserved): data is written as is and
                        // becomes the new row (dma/vif/stmod, real PS2).
                        self.row[c] = d[c];
                        d[c]
                    }
                    _ => d[c],
                },
                (0 | 1, _) => self.row[c],
                (2, _) => self.col[p],
                _ => continue,
            };
            vu.data[at + 4 * c..at + 4 * c + 4].copy_from_slice(&v.to_le_bytes());
        }
    }

    /// MSCAL/MSCALF (`start` = byte address) or MSCNT (`None`): hand over
    /// TOP/ITOP, flip the double buffer, run VU1 to its end (D62).
    fn run_vu(&mut self, vu: &mut Vu, start: Option<u32>, out: &mut Vec<VifOut>) {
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
        self.execute(vu, out);
    }

    /// CTC2 to CMSAR1 (EE-started VU1 microprogram): like MSCAL but without
    /// touching TOP/ITOP or the double buffer (VIF is not involved). `pc` is
    /// a byte address. Runs synchronously to the E-bit end.
    pub fn start_vu1_direct(&mut self, vu: &mut Vu, pc: u32, out: &mut Vec<VifOut>) {
        vu.start(pc);
        self.execute(vu, out);
    }

    /// Runs the started unit to its end (or the budget) and collects XGKICK
    /// packets; shared by MSCAL/MSCNT and CMSAR1 starts.
    fn execute(&mut self, vu: &mut Vu, out: &mut Vec<VifOut>) {
        self.vu_runs += 1;
        let budget = if self.vu_budget == 0 {
            VU1_STEP_BUDGET
        } else {
            self.vu_budget
        };
        let stop = if self.reference {
            vu.run_reference(budget)
        } else {
            vu.run(budget)
        };
        match stop {
            Stop::Ended => self.vu_stop = None,
            s => self.vu_stop = Some(s),
        }
        // XGKICK packets (PATH1, D63) go to the GIF in kick order.
        out.extend(vu.gif_out.drain(..).map(VifOut::Gif));
    }

    /// NUM register: writes of the current UNPACK still to do (0 when none).
    fn num_left(&self) -> u32 {
        match self.pending {
            // VIF0's NUM is 8 bits (256 reads as 0), VIF1's is wider.
            Pending::Unpack { .. } => {
                let left = self.unpack.num - self.unpack.n;
                if self.is0 {
                    left & 0xFF
                } else {
                    left
                }
            }
            _ => 0,
        }
    }

    /// Whether the VIF is between commands (no data words outstanding).
    pub fn idle(&self) -> bool {
        self.pending == Pending::Code
    }

    /// Whether the VIF stopped consuming words (i-bit stall).
    pub fn stalled(&self) -> bool {
        self.int_stall
    }

    /// FBRST.RST: back to the power-on state (VU1 is not touched; the run
    /// budget is a host setting and is kept).
    pub fn reset(&mut self) {
        *self = Vif1 {
            is0: self.is0,
            vu_budget: self.vu_budget,
            reference: self.reference,
            ..Vif1::default()
        };
    }

    /// FBRST.STC: clears the i-bit stall, STAT.INT and a reserved-code stop,
    /// then replays the held words (which may stall again, D63).
    pub fn resume(&mut self, vu: &mut Vu, out: &mut Vec<VifOut>) {
        self.int_stall = false;
        self.int_flag = false;
        self.stopped = None;
        for w in std::mem::take(&mut self.held) {
            self.word(w, vu, out);
        }
    }

    /// Register values for the EE view (D62): (offset from 0x1000_3C00,
    /// value).
    pub fn registers(&self) -> Vec<(u32, u32)> {
        let stat = if self.int_stall {
            2 // VPS: decoding (stalled after an i-bit command)
        } else {
            !self.idle() as u32 // VPS: waiting for data (simplified)
        } | if self.mark_flag { STAT_MRK } else { 0 }
            | if self.dbf { STAT_DBF } else { 0 }
            | if self.int_stall { STAT_VIS } else { 0 }
            | if self.int_flag { STAT_INT } else { 0 }
            | if self.stopped.is_some() { STAT_ER1 } else { 0 };
        let mut r = vec![
            (0x00, stat),
            (0x20, self.err),
            (0x30, self.mark as u32),
            (0x40, self.cl as u32 | (self.wl as u32) << 8),
            (0x50, self.mode as u32),
            (0x60, self.num_left()),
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
    fn direct_passes_qwords_and_reserved_code_stops() {
        let (mut v, mut vu) = (Vif1::default(), Vu::new(VuKind::Vu1));
        let out = feed(
            &mut v,
            &mut vu,
            &[0, 0, 0, 0x5000_0001, 1, 2, 3, 4, 0x6301_0000, 9, 9],
        );
        let mut q = [0u8; 16];
        for (i, x) in [1u32, 2, 3, 4].iter().enumerate() {
            q[4 * i..4 * i + 4].copy_from_slice(&x.to_le_bytes());
        }
        assert_eq!(out, vec![VifOut::Gif(q)]);
        assert_eq!(v.stopped, Some(0x6301_0000));
        assert_eq!(v.dropped, 2);
    }
}
