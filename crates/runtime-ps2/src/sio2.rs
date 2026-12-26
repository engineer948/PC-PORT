// SPDX-License-Identifier: GPL-3.0-or-later
//! SIO2 HLE (DECISIONS D114): the `sio2man` and `secrman` IOP libraries
//! for a program's own pad and memory-card drivers, with a DualShock 2 on
//! each controller port and a PS2 memory card (8 MiB, backed by a host file)
//! in each card slot.
//!
//! Derived code notice: the device reply sequences (DualShock 2 command
//! bytes, memory-card command replies, the SIO2 status words and the way a
//! queue of SEND3 entries is split into per-device sub-transfers) are adapted
//! from PCSX2 (`pcsx2/SIO/Sio2.cpp`, `SIO/Pad/PadDualshock2.cpp`,
//! `SIO/Memcard/MemoryCardProtocol.cpp`, `SIO/SioTypes.h`;
//! GPL-3.0-or-later, PCSX2 Dev Team; see CREDITS.md). Export numbers, the
//! `sio2_transfer_data_t` layout and the semantics of each export (transfer
//! lock, multitap defaults) are facts from ps2sdk's `iop/sio/sio2man` and
//! `secrman.h` (AFL-2.0, facts only). Everything is re-implemented in our
//! own design; all guest pointers and sizes are untrusted and capped.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use crate::iop::HleIop;
use crate::iopcpu::*;
use crate::ioplibs::{sema_signal, sema_wait, Ret};
use crate::pad::{PadInput, PRESSURE_ORDER};

/// First byte of every sub-transfer: which kind of device is addressed.
pub const MODE_PAD: u8 = 0x01;
pub const MODE_MTAP: u8 = 0x21;
pub const MODE_IR: u8 = 0x61;
pub const MODE_MC: u8 = 0x81;

/// `stat6c` (SIO2 RECV1) words. Drivers test `stat6c & 0xF000 == 0x1000`
/// for "device answered".
pub const STAT_CONNECTED: u32 = 0x1100;
pub const STAT_DISCONNECTED: u32 = 0x1D100;
const STAT_NO_DEVICES_MISSING: u32 = 0x1000;
const STAT_PORT_MISSING: [u32; 2] = [0x1D000, 0x2D000];
const STAT_ONE_PORT_OPEN: u32 = 0x100;
const STAT_TWO_PORTS_OPEN: u32 = 0x200;
/// `stat70` (RECV2) after every transfer.
pub const STAT70: u32 = 0xF;
/// `sio2_ctrl` value sio2man sets at start.
pub const CTRL_RESET: u32 = 0x3BC;

/// Largest sub-transfer / FIFO / DMA block handled (bytes); the hardware
/// length fields are 9 bits.
const MAX_SUB: usize = 0x200;
const MAX_FIFO: usize = 0x1000;
const MAX_DMA_BLOCKS: usize = 16;

/// Memory card geometry: 512-byte pages plus 16 spare (ECC) bytes, 16 pages
/// per erase block, 16384 pages = 8 MiB of data. The host file holds the
/// raw pages with their spare bytes (8 650 752 bytes, the layout other PS2
/// tools use for `.ps2` card images).
pub const MC_PAGE: usize = 512;
pub const MC_SPARE: usize = 16;
pub const MC_RAW_PAGE: usize = MC_PAGE + MC_SPARE;
pub const MC_BLOCK_PAGES: usize = 16;
pub const MC_PAGES: usize = 16384;
pub const MC_BYTES: usize = MC_RAW_PAGE * MC_PAGES;
/// Card terminator byte after reset / `0xF3`.
pub const MC_TERM_READY: u8 = 0x55;

/// Controller ids (second reply byte).
pub const PAD_DIGITAL: u8 = 0x41;
pub const PAD_ANALOG: u8 = 0x73;
pub const PAD_DS2: u8 = 0x79;
pub const PAD_CONFIG: u8 = 0xF3;

/// One DualShock 2 as seen over SIO2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ds2 {
    /// Current id: [`PAD_DIGITAL`], [`PAD_ANALOG`] or [`PAD_DS2`].
    pub mode: u8,
    pub config: bool,
    pub analog_light: bool,
    pub locked: bool,
    /// Poll reply mask set by command 0x4F.
    pub response_bytes: u32,
    /// Vibration map (0x4D): small motor, large motor; 0xFF = off.
    pub vib_map: [u8; 2],
    /// Last motor bytes of a poll.
    pub motors: [u8; 2],
    stage: bool,
}

impl Default for Ds2 {
    fn default() -> Self {
        Ds2 {
            mode: PAD_DIGITAL,
            config: false,
            analog_light: false,
            locked: false,
            response_bytes: 0,
            vib_map: [0xFF; 2],
            motors: [0; 2],
            stage: false,
        }
    }
}

impl Ds2 {
    /// One full-duplex exchange: `cmd[0]` is the SIO2 mode byte (0x01),
    /// `cmd[1]` the pad command. The reply has `cmd.len()` bytes.
    pub fn exchange(&mut self, cmd: &[u8], input: &PadInput) -> Vec<u8> {
        let command = cmd.get(1).copied().unwrap_or(0);
        let mut out = Vec::with_capacity(cmd.len());
        for (k, &b) in cmd.iter().enumerate() {
            let r = match k {
                0 => 0xFF,
                1 if self.config => PAD_CONFIG,
                1 => self.mode,
                2 => 0x5A,
                _ => self.data_byte(command, k, b, input),
            };
            out.push(r);
        }
        out
    }

    fn data_byte(&mut self, command: u8, k: usize, b: u8, input: &PadInput) -> u8 {
        let analog = self.mode != PAD_DIGITAL;
        match command {
            0x40 => match k {
                5 => 0x02,
                8 => 0x5A,
                _ => 0,
            },
            // Button query: which bytes a poll can carry.
            0x41 if analog => match k {
                3 | 4 => 0xFF,
                5 => 0x03,
                8 => 0x5A,
                _ => 0,
            },
            0x41 => 0,
            0x42 => self.poll(k, b, input),
            // Enter (b != 0) / exit config mode.
            0x43 => {
                if k == 3 {
                    self.config = b != 0;
                }
                0
            }
            // Mode switch: analog light, lock.
            0x44 if self.config => {
                match k {
                    3 => {
                        self.analog_light = b != 0;
                        self.mode = if b != 0 { PAD_ANALOG } else { PAD_DIGITAL };
                    }
                    4 => self.locked = b == 0x03,
                    _ => {}
                }
                0
            }
            // Status: standard pad, analog light state.
            0x45 => match k {
                3 => 0x03,
                4 | 6 => 0x02,
                5 => self.analog_light as u8,
                7 => 0x01,
                _ => 0,
            },
            0x46 => match k {
                3 => {
                    self.stage = b != 0;
                    0
                }
                5 => 0x01,
                6 => [0x02, 0x01][self.stage as usize],
                7 => self.stage as u8,
                8 => [0x0A, 0x14][self.stage as usize],
                _ => 0,
            },
            0x47 => match k {
                5 => 0x02,
                7 => 0x01,
                _ => 0,
            },
            0x4C => match k {
                3 => {
                    self.stage = b != 0;
                    0
                }
                6 => [0x04, 0x07][self.stage as usize],
                _ => 0,
            },
            // Vibration map: answers the previous mapping.
            0x4D => match k {
                3 | 4 => std::mem::replace(&mut self.vib_map[k - 3], b),
                _ => 0xFF,
            },
            // Poll reply bytes (0x3F = analog, 0x3FFFF = with pressures).
            0x4F => {
                match k {
                    3 => self.response_bytes = b as u32,
                    4 => self.response_bytes |= (b as u32) << 8,
                    5 => {
                        self.response_bytes |= (b as u32) << 16;
                        (self.analog_light, self.mode) = match self.response_bytes {
                            0x3F => (true, PAD_ANALOG),
                            0x3_FFFF => (true, PAD_DS2),
                            _ => (false, PAD_DIGITAL),
                        };
                    }
                    8 => return 0x5A,
                    _ => {}
                }
                0
            }
            _ => 0,
        }
    }

    /// Poll (0x42) reply byte `k`: buttons (active low, the low byte of
    /// [`PadInput::buttons`] first), right stick x/y, left stick x/y, then
    /// the 12 pressures (a key is fully pressed or not at all, D96).
    fn poll(&mut self, k: usize, b: u8, input: &PadInput) -> u8 {
        match k {
            3 | 4 => {
                self.motors[k - 3] = b;
                (input.buttons >> (8 * (k - 3))) as u8
            }
            5..=8 => input.sticks[k - 5],
            9..=20 => {
                let bit = PRESSURE_ORDER[k - 9];
                if input.buttons & bit == 0 {
                    0xFF
                } else {
                    0
                }
            }
            _ => 0,
        }
    }
}

/// A PS2 memory card. The image is loaded from the host file on first use;
/// a missing file is a blank (all 0xFF, unformatted) card, which the
/// program can format. The file is created on the first write and every
/// change is written through.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct MemCard {
    /// Host file (`<save dir>/mcdN.ps2`); `None` = the card lives in memory.
    pub path: Option<PathBuf>,
    /// Card image; `None` = blank and not yet written.
    data: Option<Vec<u8>>,
    loaded: bool,
    /// The host file exists with a wrong size or is a symlink: the card is
    /// reported absent so the file is never overwritten.
    pub absent: bool,
    /// The host file mirrors `data`.
    on_disk: bool,
    term: u8,
    /// Byte address of the next read/write (`page * 528 + offset`).
    addr: usize,
    /// Write-data commands (report).
    pub writes: u64,
    pub io_errors: u64,
}

impl std::fmt::Debug for MemCard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemCard")
            .field("path", &self.path)
            .field("loaded", &self.loaded)
            .field("written", &self.data.is_some())
            .field("absent", &self.absent)
            .field("addr", &self.addr)
            .finish()
    }
}

impl MemCard {
    fn load(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        self.term = MC_TERM_READY;
        let Some(p) = self.path.clone() else { return };
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_symlink() || !m.is_file() => {
                eprintln!(
                    "[pc-port] memory card {}: not a plain file, card left out",
                    p.display()
                );
                self.absent = true;
            }
            Ok(m) if m.len() != MC_BYTES as u64 => {
                eprintln!(
                    "[pc-port] memory card {}: {} bytes, expected {MC_BYTES}; card left out",
                    p.display(),
                    m.len()
                );
                self.absent = true;
            }
            Ok(_) => match std::fs::read(&p) {
                Ok(d) if d.len() == MC_BYTES => {
                    self.data = Some(d);
                    self.on_disk = true;
                }
                _ => self.absent = true,
            },
            Err(_) => {} // no file yet: a blank card
        }
    }

    /// Whether a card is inserted (loads the image on first use).
    pub fn present(&mut self) -> bool {
        self.load();
        !self.absent
    }

    fn read(&self, at: usize, n: usize) -> Vec<u8> {
        (at..at + n)
            .map(|i| {
                self.data
                    .as_ref()
                    .and_then(|d| d.get(i).copied())
                    .unwrap_or(0xFF)
            })
            .collect()
    }

    /// Writes (or with `bytes == None` erases to 0xFF) `n` bytes at `at`,
    /// inside the card only, and mirrors them to the host file.
    fn change(&mut self, at: usize, n: usize, bytes: Option<&[u8]>) {
        if at >= MC_BYTES {
            return;
        }
        let n = n.min(MC_BYTES - at);
        let d = self.data.get_or_insert_with(|| vec![0xFF; MC_BYTES]);
        match bytes {
            Some(b) => d[at..at + n].copy_from_slice(&b[..n]),
            None => d[at..at + n].fill(0xFF),
        }
        self.persist(at, n);
    }

    fn persist(&mut self, at: usize, n: usize) {
        use std::io::{Seek, SeekFrom, Write};
        let (Some(p), Some(d)) = (self.path.as_ref(), self.data.as_ref()) else {
            return;
        };
        let r = if self.on_disk {
            std::fs::OpenOptions::new()
                .write(true)
                .open(p)
                .and_then(|mut f| {
                    f.seek(SeekFrom::Start(at as u64))?;
                    f.write_all(&d[at..at + n])
                })
        } else {
            // First change: the whole image (no symlink may sit there).
            let ok = std::fs::symlink_metadata(p).map_or(true, |m| m.is_file());
            if !ok {
                Err(std::io::Error::other("not a plain file"))
            } else {
                p.parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|_| std::fs::write(p, d))
            }
        };
        match r {
            Ok(()) => self.on_disk = true,
            Err(e) => {
                if self.io_errors == 0 {
                    eprintln!("[pc-port] memory card {}: {e}", p.display());
                }
                self.io_errors += 1;
            }
        }
    }

    /// One exchange: `cmd[0]` = 0x81, `cmd[1]` = the card command. Returns
    /// the reply (`cmd.len()` bytes) and whether a card answered.
    pub fn exchange(&mut self, cmd: &[u8]) -> (Vec<u8>, bool) {
        if !self.present() {
            return (vec![0xFF; cmd.len()], false);
        }
        let arg = |i: usize| cmd.get(i).copied().unwrap_or(0);
        let mut out = vec![0u8, 0];
        let term = |out: &mut Vec<u8>, len: usize, t: u8| {
            out.resize(len.max(out.len() + 2) - 2, 0);
            out.extend([0x2B, t]);
        };
        match arg(1) {
            // Probe, end of write/erase, end of read/write.
            0x11 | 0x12 | 0x81 => term(&mut out, 4, self.term),
            // Erase the block at the current address.
            0x82 => {
                self.change(self.addr, MC_BLOCK_PAGES * MC_RAW_PAGE, None);
                term(&mut out, 4, self.term);
            }
            // Set erase / write / read address: page (LE u32), xor check.
            0x21..=0x23 => {
                let page = u32::from_le_bytes([arg(2), arg(3), arg(4), arg(5)]);
                self.addr = (page as usize).saturating_mul(MC_RAW_PAGE);
                term(&mut out, 9, self.term);
            }
            // Card spec: page size, pages per block, page count, xor.
            0x26 => {
                let spec = [
                    (MC_PAGE as u16).to_le_bytes().as_slice(),
                    (MC_BLOCK_PAGES as u16).to_le_bytes().as_slice(),
                    (MC_PAGES as u32).to_le_bytes().as_slice(),
                ]
                .concat();
                out.push(0x2B);
                out.extend(&spec);
                out.push(spec.iter().fold(0, |a, b| a ^ b));
                out.push(self.term);
            }
            0x27 => {
                self.term = arg(2);
                out.extend([0, 0x2B, self.term]);
            }
            0x28 => out.extend([0x2B, self.term, self.term]),
            // Write data: length, bytes, xor.
            0x42 => {
                let n = arg(2) as usize;
                let data: Vec<u8> = (0..n).map(|i| arg(3 + i)).collect();
                self.change(self.addr, n, Some(&data));
                self.writes += 1;
                self.addr = self.addr.saturating_add(n);
                out.extend([0, 0x2B]);
                out.resize(out.len() + n, 0);
                out.extend([data.iter().fold(0, |a, b| a ^ b), self.term]);
            }
            // Read data: length; reply bytes, xor.
            0x43 => {
                let n = arg(2) as usize;
                let data = self.read(self.addr, n);
                self.addr = self.addr.saturating_add(n);
                out.extend([0, 0x2B]);
                out.extend(&data);
                out.extend([data.iter().fold(0, |a, b| a ^ b), self.term]);
            }
            0xBF | 0xF7 => term(&mut out, 5, self.term),
            0xF3 => {
                self.term = MC_TERM_READY;
                term(&mut out, 5, self.term);
            }
            // Authentication steps: answered so the handshake goes on
            // (the HLE secrman reports success without them, D114).
            0xF0 => match arg(2) {
                0x01 | 0x02 | 0x04 | 0x0F | 0x11 | 0x13 => {
                    out.extend([0, 0x2B]);
                    out.resize(out.len() + 8, 0);
                    let x = (3..11).fold(0, |a, i| a ^ arg(i));
                    out.extend([x, self.term]);
                }
                0x06 | 0x07 | 0x0B => term(&mut out, 14, self.term),
                _ => term(&mut out, 5, self.term),
            },
            _ => {}
        }
        out.resize(cmd.len(), 0);
        (out, true)
    }
}

/// The SIO2 interface: its registers, FIFOs and the devices behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sio2 {
    pub pads: [Ds2; 2],
    pub cards: [MemCard; 2],
    pub ctrl: u32,
    pub port_ctrl1: [u32; 4],
    pub port_ctrl2: [u32; 4],
    pub regdata: [u32; 16],
    pub stat6c: u32,
    pub stat70: u32,
    pub stat74: u32,
    pub unk78: u32,
    pub unk7c: u32,
    pub stat: u32,
    fifo_in: Vec<u8>,
    fifo_out: VecDeque<u8>,
    /// Completed transfers (report).
    pub transfers: u64,
    /// `sio2_set_intr_handler` (recorded; transfers complete at once).
    pub intr_handler: (u32, u32),
    /// `sio2_mtap_*_set` callbacks (recorded; no multitap is connected,
    /// so the defaults always answer).
    pub mtap_callbacks: [u32; 4],
    /// `SecrSetMcCommandHandler` / `SecrSetMcDevIDHandler` (recorded).
    pub secr_handlers: [u32; 2],
}

impl Default for Sio2 {
    fn default() -> Self {
        Sio2 {
            pads: Default::default(),
            cards: Default::default(),
            ctrl: CTRL_RESET,
            port_ctrl1: [0; 4],
            port_ctrl2: [0; 4],
            regdata: [0; 16],
            stat6c: STAT_DISCONNECTED,
            stat70: STAT70,
            stat74: 0,
            unk78: 0,
            unk7c: 0,
            stat: 0,
            fifo_in: Vec::new(),
            fifo_out: VecDeque::new(),
            transfers: 0,
            intr_handler: (0, 0),
            mtap_callbacks: [0; 4],
            secr_handlers: [0; 2],
        }
    }
}

/// One SEND3 entry: port (0/1 pads, 2/3 the same ports seen by the card
/// driver), bytes sent, bytes expected back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sub {
    pub port: usize,
    pub len: usize,
    pub rlen: usize,
}

/// The sub-transfers queued in `regdata`: up to the first zero entry.
pub fn sub_transfers(regdata: &[u32; 16]) -> Vec<Sub> {
    regdata
        .iter()
        .take_while(|&&r| r != 0 && (r >> 8) & 0x1FF != 0)
        .map(|&r| Sub {
            port: (r & 3) as usize,
            len: ((r >> 8) & 0x1FF) as usize,
            rlen: ((r >> 18) & 0x1FF) as usize,
        })
        .collect()
}

impl Sio2 {
    /// Points the cards at `<dir>/mcd0.ps2` and `<dir>/mcd1.ps2` (only
    /// before their first use).
    pub fn set_save_dir(&mut self, dir: Option<&Path>) {
        for (i, c) in self.cards.iter_mut().enumerate() {
            if !c.loaded {
                c.path = dir.map(|d| d.join(format!("mcd{i}.ps2")));
            }
        }
    }

    /// Hands one sub-transfer to the device its mode byte addresses and
    /// updates `stat6c`. The reply has `bytes.len()` bytes.
    fn device(&mut self, port: usize, bytes: &[u8], input: &PadInput) -> Vec<u8> {
        let phys = port & 1;
        let open = |s: &mut u32| {
            if *s & STAT_ONE_PORT_OPEN != 0 {
                *s = (*s & !STAT_ONE_PORT_OPEN) | STAT_TWO_PORTS_OPEN;
            } else {
                *s |= STAT_ONE_PORT_OPEN;
            }
            *s |= STAT_NO_DEVICES_MISSING;
        };
        match bytes.first().copied() {
            Some(MODE_PAD) => {
                open(&mut self.stat6c);
                let neutral = PadInput::default();
                let input = if phys == 0 { input } else { &neutral };
                self.pads[phys].exchange(bytes, input)
            }
            Some(MODE_MC) => {
                let (out, ok) = self.cards[phys].exchange(bytes);
                self.stat6c = if ok {
                    STAT_CONNECTED
                } else {
                    STAT_DISCONNECTED
                };
                out
            }
            // No multitap: what the hardware shows for a missing device.
            Some(MODE_MTAP) => {
                open(&mut self.stat6c);
                self.stat6c |= STAT_PORT_MISSING[0];
                vec![0xFF; bytes.len()]
            }
            _ => {
                self.stat6c = STAT_DISCONNECTED;
                vec![0xFF; bytes.len()]
            }
        }
    }

    /// Runs the queued `regdata` entries. `get_in(i, len)` supplies the
    /// bytes of sub-transfer `i` (`None`: no more data, the queue stops).
    /// Returns each sub-transfer's reply.
    pub fn run_queue(
        &mut self,
        input: &PadInput,
        mut get_in: impl FnMut(usize, usize) -> Option<Vec<u8>>,
    ) -> Vec<Vec<u8>> {
        self.stat6c = 0;
        let mut replies = Vec::new();
        for (i, s) in sub_transfers(&self.regdata).into_iter().enumerate() {
            let Some(mut bytes) = get_in(i, s.len.min(MAX_SUB)) else {
                break;
            };
            bytes.truncate(MAX_SUB);
            if bytes.is_empty() {
                break;
            }
            replies.push(self.device(s.port, &bytes, input));
        }
        if replies.is_empty() {
            self.stat6c = STAT_DISCONNECTED;
        }
        self.stat70 = STAT70;
        self.stat74 = 0;
        self.transfers += 1;
        replies
    }

    /// `sio2_transfer(td)`: copies the port and queue registers, sends the
    /// input bytes (PIO from `td->in`, or one DMA block per sub-transfer),
    /// stores the replies (to `td->out`, or one DMA block each) and the
    /// three status words.
    pub fn transfer(&mut self, cpu: &mut IopCpu, input: &PadInput, td: u32) {
        let w = |o: u32| cpu.r32(td.wrapping_add(o));
        for i in 0..4u32 {
            self.port_ctrl1[i as usize] = w(4 + 4 * i);
            self.port_ctrl2[i as usize] = w(20 + 4 * i);
        }
        for i in 0..16u32 {
            self.regdata[i as usize] = w(40 + 4 * i);
        }
        let (in_size, out_size) = (w(108) as usize, w(112) as usize);
        let (in_ptr, out_ptr) = (w(116), w(120));
        let (in_dma, in_blk, in_cnt) =
            (w(124), (w(128) as usize).saturating_mul(4), w(132) as usize);
        let (out_dma, out_blk, out_cnt) =
            (w(136), (w(140) as usize).saturating_mul(4), w(144) as usize);
        let (in_blk, out_blk) = (in_blk.min(MAX_SUB), out_blk.min(MAX_SUB));
        let replies = if in_dma != 0 {
            let n = in_cnt.min(MAX_DMA_BLOCKS);
            let c: &IopCpu = cpu;
            self.run_queue(input, |i, len| {
                (i < n).then(|| {
                    c.read_bytes(
                        in_dma.wrapping_add((i * in_blk) as u32),
                        len.min(in_blk) as u32,
                    )
                })
            })
        } else {
            let stream = cpu.read_bytes(in_ptr, in_size.min(MAX_FIFO) as u32);
            let mut pos = 0;
            self.run_queue(input, |_, len| {
                let s = stream.get(pos..(pos + len).min(stream.len()))?.to_vec();
                pos += s.len();
                Some(s)
            })
        };
        if out_dma != 0 {
            for (i, r) in replies.iter().enumerate().take(out_cnt.min(MAX_DMA_BLOCKS)) {
                let mut b = r.clone();
                b.resize(out_blk, 0);
                cpu.write_bytes(out_dma.wrapping_add((i * out_blk) as u32), &b);
            }
        } else {
            let mut s: Vec<u8> = replies.concat();
            s.resize(out_size.min(MAX_FIFO), 0xFF);
            cpu.write_bytes(out_ptr, &s);
        }
        cpu.w32(td, self.stat6c);
        cpu.w32(td.wrapping_add(36), self.stat70);
        cpu.w32(td.wrapping_add(104), self.stat74);
    }

    /// Register-level start (`sio2_ctrl_set` with bit 0, `sio2_set_ctrl_1`):
    /// runs the queue on the bytes pushed with `sio2_data_out`.
    fn start(&mut self, input: &PadInput) {
        let stream = std::mem::take(&mut self.fifo_in);
        let mut pos = 0;
        let replies = self.run_queue(input, |_, len| {
            let s = stream.get(pos..(pos + len).min(stream.len()))?.to_vec();
            pos += s.len();
            Some(s)
        });
        self.fifo_out.clear();
        self.fifo_out.extend(replies.concat());
        self.ctrl &= !1;
    }
}

/// `sio2_mtap_change_slot` without a multitap: slot 0 (or -1 = unchanged)
/// succeeds on each of the 4 ports; the result flags go to `arg[4..8]`.
fn mtap_change_slot_default(cpu: &mut IopCpu, arg: u32) -> i32 {
    let mut sum = 0;
    for i in 0..4u32 {
        let ok = (cpu.r32(arg.wrapping_add(4 * i)) as i32).wrapping_add(1) < 2;
        cpu.w32(arg.wrapping_add(16 + 4 * i), ok as u32);
        sum += ok as i32;
    }
    (sum == 4) as i32
}

impl HleIop {
    /// The input of port 0 right now (keyboard, gamepad or `--pad-script`).
    fn sio2_prepare(&mut self) -> PadInput {
        self.sio2.set_save_dir(self.files.save_root.as_deref());
        self.pads.input
    }

    /// `sio2man` exports (ps2sdk `exports.tab` numbering; 27..=47 are the
    /// "2" aliases of 4..=24, export 28 repeats `sio2_ctrl_set2`).
    pub(crate) fn sio2man(&mut self, cpu: &mut IopCpu, f: u32) -> Option<Ret> {
        let f = match f {
            27 | 28 => 4,
            29..=47 => f - 23,
            48..=50 => 23, // mtap / rm / imode transfer_init
            51 => 25,      // sio2_transfer2
            52 | 62 => 26, // transfer_reset2 / 3
            61 | 63 => 23, // pad2 / mc2 transfer_init
            f => f,
        };
        let (a0, a1) = (cpu.arg(0), cpu.arg(1));
        let n = (a0 & 3) as usize;
        let s = &mut self.sio2;
        let r = match f {
            0..=3 => 0, // _start, _retonly, _deinit
            4 => {
                s.ctrl = a0;
                if a0 & 1 != 0 {
                    let input = self.sio2_prepare();
                    self.sio2.start(&input);
                }
                0
            }
            5 => s.ctrl,
            6 => s.stat6c,
            7 => {
                s.port_ctrl1[n] = a1;
                0
            }
            8 => s.port_ctrl1[n],
            9 => {
                s.port_ctrl2[n] = a1;
                0
            }
            10 => s.port_ctrl2[n],
            11 => s.stat70,
            12 => {
                let i = (a0 & 15) as usize;
                s.regdata[i] = a1;
                if i == 0 {
                    s.fifo_in.clear();
                }
                0
            }
            13 => s.regdata[(a0 & 15) as usize],
            14 => s.stat74,
            15 => {
                s.unk78 = a0;
                0
            }
            16 => s.unk78,
            17 => {
                s.unk7c = a0;
                0
            }
            18 => s.unk7c,
            19 => {
                if s.fifo_in.len() < MAX_FIFO {
                    s.fifo_in.push(a0 as u8);
                }
                0
            }
            20 => s.fifo_out.pop_front().unwrap_or(0xFF) as u32,
            21 => {
                s.stat = a0;
                0
            }
            22 => s.stat,
            // Transfer lock (ps2sdk: a semaphore, initial 1, max 64).
            23 | 24 => {
                let id = sio2_lock(cpu);
                return sema_wait(cpu, id, false);
            }
            25 => {
                let input = self.sio2_prepare();
                self.sio2.transfer(cpu, &input, a0);
                1
            }
            26 => {
                let id = sio2_lock(cpu);
                sema_signal(cpu, id);
                0
            }
            53..=56 => {
                s.mtap_callbacks[f as usize - 53] = a0;
                0
            }
            57 => mtap_change_slot_default(cpu, a0) as u32,
            58 | 59 => 1, // mtap_get_slot_max(2): one slot per port
            60 => 0,      // mtap_update_slots
            64 => {
                s.intr_handler = (a0, a1);
                0
            }
            65 => {
                s.ctrl |= 0xC;
                0
            }
            66 => {
                s.ctrl |= 1;
                let input = self.sio2_prepare();
                self.sio2.start(&input);
                0
            }
            67 => 0, // sio2_wait_for_intr: transfers are already complete
            _ => return None,
        };
        Some(Ret::V(r))
    }

    /// `secrman` (D114): MagicGate authentication is not emulated. The
    /// handler registrations are recorded and `SecrAuthCard` reports
    /// success at once (returns 1), so card drivers go on as after a
    /// passed handshake; `SecrResetAuthCard` does nothing.
    pub(crate) fn secrman(&mut self, cpu: &mut IopCpu, f: u32) -> Option<Ret> {
        match f {
            0..=3 => Some(Ret::V(0)),
            4 | 5 => {
                self.sio2.secr_handlers[f as usize - 4] = cpu.arg(0);
                Some(Ret::V(0))
            }
            6 => Some(Ret::V(1)), // SecrAuthCard(port, slot, cnum)
            7 => Some(Ret::V(0)), // SecrResetAuthCard
            _ => None,
        }
    }
}

/// The transfer-lock semaphore, created on first use.
fn sio2_lock(cpu: &mut IopCpu) -> u32 {
    let ok = cpu.sio2_lock != 0
        && cpu
            .semas
            .get(cpu.sio2_lock as usize - 1)
            .is_some_and(Option::is_some);
    if !ok {
        cpu.sio2_lock = crate::ioplibs::new_sema(cpu, 1, 64).unwrap_or(0);
    }
    cpu.sio2_lock
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pad::*;

    fn poll(p: &mut Ds2, len: usize, input: &PadInput) -> Vec<u8> {
        let mut c = vec![0u8; len];
        c[0] = MODE_PAD;
        c[1] = 0x42;
        p.exchange(&c, input)
    }

    fn cmd(p: &mut Ds2, bytes: &[u8]) -> Vec<u8> {
        let mut c = vec![MODE_PAD];
        c.extend(bytes);
        c.resize(9, 0);
        p.exchange(&c, &PadInput::default())
    }

    #[test]
    fn digital_poll_reports_buttons_active_low() {
        let mut p = Ds2::default();
        let input = PadInput::pressed(BTN_START | BTN_CROSS);
        let r = poll(&mut p, 5, &input);
        assert_eq!(r, [0xFF, PAD_DIGITAL, 0x5A, !0x08, !0x40]);
    }

    #[test]
    fn config_sequence_switches_to_analog_then_pressure_mode() {
        let mut p = Ds2::default();
        // Enter config: the reply id is already the current mode.
        assert_eq!(cmd(&mut p, &[0x43, 0, 1])[1], PAD_DIGITAL);
        assert!(p.config);
        // Status in config mode: id 0xF3, analog light off.
        let st = cmd(&mut p, &[0x45, 0, 0]);
        assert_eq!(&st[1..8], &[PAD_CONFIG, 0x5A, 0x03, 0x02, 0x00, 0x02, 0x01]);
        // Analog on and locked.
        cmd(&mut p, &[0x44, 0, 1, 3]);
        assert_eq!((p.mode, p.locked, p.analog_light), (PAD_ANALOG, true, true));
        assert_eq!(cmd(&mut p, &[0x45, 0, 0])[5], 1);
        // Vibration map answers the previous mapping (0xFF = none).
        let v = cmd(&mut p, &[0x4D, 0, 0, 1, 0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(&v[3..5], &[0xFF, 0xFF]);
        assert_eq!(p.vib_map, [0, 1]);
        // Constants.
        assert_eq!(&cmd(&mut p, &[0x46, 0, 0])[3..9], &[0, 0, 1, 2, 0, 0x0A]);
        assert_eq!(&cmd(&mut p, &[0x46, 0, 1])[3..9], &[0, 0, 1, 1, 1, 0x14]);
        assert_eq!(cmd(&mut p, &[0x4C, 0, 1])[6], 0x07);
        assert_eq!(cmd(&mut p, &[0x47, 0, 0])[5], 0x02);
        // Pressures on.
        let r = cmd(&mut p, &[0x4F, 0, 0xFF, 0xFF, 0x03, 0, 0, 0]);
        assert_eq!(r[8], 0x5A);
        assert_eq!(p.mode, PAD_DS2);
        // Leave config.
        cmd(&mut p, &[0x43, 0, 0]);
        assert!(!p.config);
        let input = PadInput {
            buttons: !(BTN_RIGHT | BTN_R2),
            sticks: [0x10, 0x20, 0x30, 0x40],
        };
        let r = poll(&mut p, 21, &input);
        assert_eq!(&r[1..3], &[PAD_DS2, 0x5A]);
        assert_eq!(&r[3..5], &[!0x20u8, !0x02u8]);
        assert_eq!(&r[5..9], &[0x10, 0x20, 0x30, 0x40]);
        // Pressure order: right, left, up, down, △, ○, ×, □, L1, R1, L2, R2.
        assert_eq!(r[9], 0xFF);
        assert!(r[10..20].iter().all(|&b| b == 0));
        assert_eq!(r[20], 0xFF);
    }

    #[test]
    fn analog_poll_and_digital_fallback() {
        let mut p = Ds2::default();
        cmd(&mut p, &[0x43, 0, 1]);
        cmd(&mut p, &[0x44, 0, 1, 0]);
        cmd(&mut p, &[0x43, 0, 0]);
        let r = poll(&mut p, 9, &PadInput::default());
        assert_eq!(
            r,
            [0xFF, PAD_ANALOG, 0x5A, 0xFF, 0xFF, 0x80, 0x80, 0x80, 0x80]
        );
        // 0x4F with the analog mask only, then digital again via 0x44 0.
        cmd(&mut p, &[0x43, 0, 1]);
        cmd(&mut p, &[0x4F, 0, 0x3F, 0, 0]);
        assert_eq!(p.mode, PAD_ANALOG);
        cmd(&mut p, &[0x44, 0, 0, 0]);
        assert_eq!(p.mode, PAD_DIGITAL);
        // Mode switch outside config mode is ignored.
        cmd(&mut p, &[0x43, 0, 0]);
        cmd(&mut p, &[0x44, 0, 1, 0]);
        assert_eq!(p.mode, PAD_DIGITAL);
    }

    fn mc(c: &mut MemCard, bytes: &[u8], len: usize) -> Vec<u8> {
        let mut v = vec![MODE_MC];
        v.extend(bytes);
        v.resize(len, 0);
        let (r, ok) = c.exchange(&v);
        assert!(ok);
        r
    }

    fn set_page(c: &mut MemCard, op: u8, page: u32) {
        let b = page.to_le_bytes();
        let x = b.iter().fold(0, |a, v| a ^ v);
        let r = mc(c, &[op, b[0], b[1], b[2], b[3], x], 9);
        assert_eq!(&r[7..], &[0x2B, c.term]);
    }

    fn tmp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pcport-sio2-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn memory_card_probe_spec_and_terminator() {
        let mut c = MemCard::default();
        assert_eq!(mc(&mut c, &[0x11], 4), [0, 0, 0x2B, 0x55]);
        let s = mc(&mut c, &[0x26], 13);
        assert_eq!(
            s,
            [0, 0, 0x2B, 0x00, 0x02, 0x10, 0x00, 0x00, 0x40, 0x00, 0x00, 0x52, 0x55]
        );
        assert_eq!(mc(&mut c, &[0x27, 0x5A], 5), [0, 0, 0, 0x2B, 0x5A]);
        assert_eq!(mc(&mut c, &[0x28], 5), [0, 0, 0x2B, 0x5A, 0x5A]);
        assert_eq!(mc(&mut c, &[0xF3], 5), [0, 0, 0, 0x2B, 0x55]);
        // Auth XOR step: xor of the 8 data bytes before the terminator.
        let r = mc(&mut c, &[0xF0, 0x01, 1, 2, 4, 8, 16, 32, 64, 128], 14);
        assert_eq!(&r[2..4], &[0, 0x2B]);
        assert_eq!(&r[12..], &[0xFF, 0x55]);
    }

    #[test]
    fn memory_card_write_read_erase_round_trip_on_a_host_file() {
        let dir = tmp_dir("rw");
        let mut c = MemCard {
            path: Some(dir.join("mcd0.ps2")),
            ..MemCard::default()
        };
        // A blank card reads 0xFF and creates no file.
        set_page(&mut c, 0x23, 5);
        let r = mc(&mut c, &[0x43, 128], 134);
        assert!(r[4..132].iter().all(|&b| b == 0xFF));
        assert!(!dir.exists());
        // Write 4 x 128 bytes + 16 spare bytes of page 5.
        set_page(&mut c, 0x22, 5);
        let page: Vec<u8> = (0..MC_RAW_PAGE).map(|i| (i * 7) as u8).collect();
        for chunk in page[..MC_PAGE].chunks(128) {
            let mut b = vec![0x42, 128];
            b.extend(chunk);
            let r = mc(&mut c, &b, 134);
            assert_eq!(&r[2..4], &[0, 0x2B]);
            assert_eq!(r[132], chunk.iter().fold(0, |a, v| a ^ v));
        }
        let mut b = vec![0x42, 16];
        b.extend(&page[MC_PAGE..]);
        mc(&mut c, &b, 22);
        let file = std::fs::read(dir.join("mcd0.ps2")).unwrap();
        assert_eq!(file.len(), MC_BYTES);
        assert_eq!(&file[5 * MC_RAW_PAGE..6 * MC_RAW_PAGE], &page[..]);
        // A fresh card object reads it back from the file.
        let mut c2 = MemCard {
            path: Some(dir.join("mcd0.ps2")),
            ..MemCard::default()
        };
        set_page(&mut c2, 0x23, 5);
        let r = mc(&mut c2, &[0x43, 128], 134);
        assert_eq!(&r[4..132], &page[..128]);
        assert_eq!(r[132], page[..128].iter().fold(0, |a, v| a ^ v));
        // Erase block 0 (pages 0..16) → 0xFF again, on disk too.
        set_page(&mut c2, 0x21, 0);
        mc(&mut c2, &[0x82], 4);
        set_page(&mut c2, 0x23, 5);
        let r = mc(&mut c2, &[0x43, 128], 134);
        assert!(r[4..132].iter().all(|&b| b == 0xFF));
        let file = std::fs::read(dir.join("mcd0.ps2")).unwrap();
        assert!(file[..MC_BLOCK_PAGES * MC_RAW_PAGE]
            .iter()
            .all(|&b| b == 0xFF));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_sized_card_file_is_left_alone_and_reads_as_no_card() {
        let dir = tmp_dir("bad");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mcd0.ps2"), b"not a card").unwrap();
        let mut c = MemCard {
            path: Some(dir.join("mcd0.ps2")),
            ..MemCard::default()
        };
        let (r, ok) = c.exchange(&[MODE_MC, 0x11, 0, 0]);
        assert!(!ok);
        assert_eq!(r, [0xFF; 4]);
        assert_eq!(std::fs::read(dir.join("mcd0.ps2")).unwrap(), b"not a card");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hostile_addresses_and_lengths_stay_inside_the_card() {
        let mut c = MemCard::default();
        set_page(&mut c, 0x22, u32::MAX);
        let mut b = vec![0x42, 255];
        b.extend([0u8; 255]);
        mc(&mut c, &b, 300);
        set_page(&mut c, 0x21, MC_PAGES as u32 - 1);
        mc(&mut c, &[0x82], 4); // last block: partly outside, clipped
        set_page(&mut c, 0x23, u32::MAX);
        let r = mc(&mut c, &[0x43, 255], 2);
        assert_eq!(r.len(), 2);
    }

    #[test]
    fn queue_decoding_and_status_words() {
        let mut s = Sio2::default();
        // Pad poll on port 0 (5 bytes) and a card probe on port 2.
        s.regdata[0] = 0x40 | 5 << 8 | 5 << 18;
        s.regdata[1] = 2 | 0x70 | 4 << 8 | 4 << 18;
        let subs = sub_transfers(&s.regdata);
        assert_eq!(
            subs,
            [
                Sub {
                    port: 0,
                    len: 5,
                    rlen: 5
                },
                Sub {
                    port: 2,
                    len: 4,
                    rlen: 4
                }
            ]
        );
        let ins = [vec![1, 0x42, 0, 0, 0], vec![0x81, 0x11, 0, 0]];
        let r = s.run_queue(&PadInput::default(), |i, _| ins.get(i).cloned());
        assert_eq!(r[0], [0xFF, 0x41, 0x5A, 0xFF, 0xFF]);
        assert_eq!(r[1], [0, 0, 0x2B, 0x55]);
        assert_eq!(s.stat6c & 0xF000, 0x1000);
        // Two pad ports in one packet: both answer, "two ports open".
        s.regdata = [0; 16];
        s.regdata[0] = 5 << 8;
        s.regdata[1] = 1 | 5 << 8;
        let ins = [vec![1, 0x42, 0, 0, 0], vec![1, 0x42, 0, 0, 0]];
        let r = s.run_queue(&PadInput::pressed(BTN_UP), |i, _| ins.get(i).cloned());
        assert_eq!(r[0][3], !0x10);
        assert_eq!(r[1][3], 0xFF, "port 1 is a pad with nothing pressed");
        assert_eq!(s.stat6c, 0x1200);
    }

    /// Hostile `sio2_transfer_data`: every size, count and pointer at its
    /// maximum. Nothing panics, writes stay bounded and wrap in IOP RAM.
    #[test]
    fn hostile_transfer_data_is_bounded() {
        let mut cpu = IopCpu::default();
        cpu.st.mem = vec![0; crate::iop::IOP_RAM_SIZE];
        let td = 0x1000;
        for o in (0..148).step_by(4) {
            cpu.w32(td + o, u32::MAX);
        }
        let mut s = Sio2::default();
        s.transfer(&mut cpu, &PadInput::default(), td);
        // PIO variant: no DMA, huge sizes, pointers at the end of RAM.
        cpu.w32(td + 124, 0);
        cpu.w32(td + 136, 0);
        cpu.w32(td + 116, 0x001F_FFF0);
        cpu.w32(td + 120, 0x001F_FFF0);
        s.transfer(&mut cpu, &PadInput::default(), td);
        assert_eq!(s.transfers, 2);
        assert_eq!(cpu.st.mem.len(), crate::iop::IOP_RAM_SIZE);
        // The only writes outside td are the bounded reply areas.
        let changed = cpu
            .st
            .mem
            .iter()
            .enumerate()
            .filter(|&(i, &b)| b != 0 && !(td as usize..td as usize + 148).contains(&i));
        assert!(changed.count() <= MAX_FIFO + MAX_DMA_BLOCKS * MAX_SUB);
    }

    #[test]
    fn missing_devices_answer_like_hardware() {
        let mut s = Sio2::default();
        s.regdata[0] = 4 << 8;
        // Multitap probe: no multitap.
        let r = s.run_queue(&PadInput::default(), |_, _| {
            Some(vec![MODE_MTAP, 0x12, 0, 0])
        });
        assert_eq!(r[0], [0xFF; 4]);
        assert_eq!(s.stat6c & 0xF000, 0xD000);
        // Infrared / unknown mode byte.
        s.run_queue(&PadInput::default(), |_, _| Some(vec![MODE_IR, 0, 0, 0]));
        assert_eq!(s.stat6c, STAT_DISCONNECTED);
        // No data at all.
        let r = s.run_queue(&PadInput::default(), |_, _| None);
        assert!(r.is_empty());
        assert_eq!(s.stat6c, STAT_DISCONNECTED);
    }
}
