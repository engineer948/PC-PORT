// SPDX-License-Identifier: GPL-3.0-or-later
//! HLE of the IOP audio server "audsrv" (RPC server [`SID_AUDSRV`], DECISIONS
//! D71): silent, but with a consistent ring-buffer model so a game's
//! `audsrv_*` calls succeed and its write/queue bookkeeping stays sane.
//!
//! Protocol facts (function numbers, error codes, supported formats, ring
//! sizing, the SPU2 block rate) come from ps2sdk `ee/rpc/audsrv` and
//! `iop/sound/audsrv` (LGPL-2, facts only, no code copied; see CREDITS.md).
//!
//! The CD functions (0x09-0x0e, 0x11-0x15) are not served; the caller
//! reports them as unimplemented RPC calls.

/// RPC server id of audsrv.
pub const SID_AUDSRV: u32 = 0x0870_884e;

pub const F_INIT: u32 = 0x00;
pub const F_QUIT: u32 = 0x01;
pub const F_FORMAT_OK: u32 = 0x02;
pub const F_SET_FORMAT: u32 = 0x03;
pub const F_PLAY_AUDIO: u32 = 0x04;
pub const F_WAIT_AUDIO: u32 = 0x05;
pub const F_STOP_AUDIO: u32 = 0x06;
pub const F_SET_VOLUME: u32 = 0x07;
pub const F_SET_THRESHOLD: u32 = 0x08;
pub const F_INIT_ADPCM: u32 = 0x16;
pub const F_LOAD_ADPCM: u32 = 0x17;
pub const F_PLAY_ADPCM: u32 = 0x18;
pub const F_SET_ADPCM_VOL: u32 = 0x19;
pub const F_AVAILABLE: u32 = 0x1a;
pub const F_QUEUED: u32 = 0x1b;
pub const F_FREE_ADPCM: u32 = 0x1c;
pub const F_IS_ADPCM_PLAYING: u32 = 0x1d;

const ERR_NOT_INITIALIZED: i32 = 1;
const ERR_FORMAT_NOT_SUPPORTED: i32 = 3;
const ERR_OUT_OF_MEMORY: i32 = 4;
const ERR_ARGS: i32 = 5;

/// (freq, bits, channels) accepted by SET_FORMAT.
const FORMATS: [(u32, u32, u32); 17] = [
    (11025, 8, 1),
    (11025, 8, 2),
    (11025, 16, 1),
    (11025, 16, 2),
    (12000, 16, 2),
    (22050, 8, 1),
    (22050, 16, 1),
    (22050, 16, 2),
    (24000, 16, 2),
    (32000, 8, 1),
    (32000, 16, 1),
    (32000, 16, 2),
    (44100, 8, 1),
    (44100, 16, 1),
    (44100, 16, 2),
    (48000, 16, 1),
    (48000, 16, 2),
];

/// SPU2 sound RAM: first free address for ADPCM samples, and the total size.
const SPU_FIRST_FREE: i64 = 0x5010;
const SPU_SIZE: i64 = 2_097_152;
/// Most ADPCM samples tracked at once.
const MAX_SAMPLES: usize = 1024;
/// ADPCM voices.
const ADPCM_CHANNELS: u32 = 24;
/// The SPU2 consumes blocks of 512 samples at 48000 Hz.
const BLOCK_SAMPLES: u64 = 512;
/// Per NTSC VSync (1001/60000 s): 48000 * 1001 / 60000 = 800.8 samples,
/// kept exact in units of 1/60 sample (800.8 * 60 = 48048).
const VSYNC_UNITS: u64 = 48048;
const BLOCK_UNITS: u64 = BLOCK_SAMPLES * 60;

/// A loaded ADPCM sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub id: u32,
    pub pitch: u32,
    pub loop_: u32,
    pub channels: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Audsrv {
    pub initialized: bool,
    pub playing: bool,
    pub feed: i64,
    pub ring: i64,
    pub writepos: i64,
    pub readpos: i64,
    pub threshold: i32,
    pub volume: i32,
    /// Total bytes accepted by PLAY_AUDIO (for later audio output).
    pub bytes_accepted: u64,
    pub samples: Vec<Sample>,
    next_spu_addr: i64,
    next_channel: u32,
    /// VSync accumulator in 1/60 sample units.
    acc: u64,
}

impl Default for Audsrv {
    fn default() -> Self {
        Self {
            initialized: false,
            playing: false,
            feed: 0,
            ring: 0,
            writepos: 0,
            readpos: 0,
            threshold: 0,
            volume: 0,
            bytes_accepted: 0,
            samples: Vec::new(),
            next_spu_addr: SPU_FIRST_FREE,
            next_channel: 0,
            acc: 0,
        }
    }
}

fn neg(code: i32) -> u32 {
    (-code) as u32
}

impl Audsrv {
    fn format_ok(freq: u32, bits: u32, ch: u32) -> bool {
        FORMATS.contains(&(freq, bits, ch))
    }

    /// Returns 0 or a negative error code.
    fn set_format(&mut self, freq: u32, bits: u32, ch: u32) -> i32 {
        if !Self::format_ok(freq, bits, ch) {
            return -ERR_FORMAT_NOT_SUPPORTED;
        }
        let shift = (bits == 16) as u32 + (ch == 2) as u32;
        self.feed = ((512 * freq as i64) / 48000) << shift;
        self.ring = self.feed * 10;
        self.writepos = 0;
        self.readpos = (self.feed * 5) & !3;
        0
    }

    pub fn available(&self) -> i64 {
        if self.writepos <= self.readpos {
            self.readpos - self.writepos
        } else {
            self.ring - (self.writepos - self.readpos)
        }
    }

    pub fn queued(&self) -> i64 {
        if self.writepos < self.readpos {
            self.ring - (self.readpos - self.writepos)
        } else {
            self.writepos - self.readpos
        }
    }

    fn play_audio(&mut self, len: i32) -> i32 {
        if !self.initialized {
            return -ERR_NOT_INITIALIZED;
        }
        self.playing = true;
        let n = (len.max(0) as i64).min(self.available());
        if self.ring > 0 {
            self.writepos = (self.writepos + n) % self.ring;
        }
        self.bytes_accepted += n as u64;
        n as i32
    }

    /// Registers a sample from its header words (`h1` = header word 1,
    /// `h2` = word 2 = pitch). Returns the reply words.
    pub fn load_adpcm(&mut self, id: u32, size: u32, h1: u32, h2: u32) -> Vec<u32> {
        if let Some(s) = self.samples.iter().find(|s| s.id == id) {
            return vec![0, s.pitch, s.loop_, s.channels];
        }
        let data = size as i64 - 16;
        if size < 16 || self.next_spu_addr + data > SPU_SIZE || self.samples.len() >= MAX_SAMPLES {
            return vec![neg(ERR_OUT_OF_MEMORY)];
        }
        let s = Sample {
            id,
            pitch: h2,
            loop_: (h1 >> 16) & 0xFF,
            channels: (h1 >> 8) & 0xFF,
        };
        self.samples.push(s);
        self.next_spu_addr += data;
        vec![0, s.pitch, s.loop_, s.channels]
    }

    fn play_adpcm(&mut self, ch: u32, id: u32) -> i32 {
        if !self.samples.iter().any(|s| s.id == id) {
            return ERR_ARGS;
        }
        let c = ch as i32;
        if (0..ADPCM_CHANNELS as i32).contains(&c) {
            return c;
        }
        // "Any channel": silent samples end at once, so just rotate.
        let r = self.next_channel;
        self.next_channel = (r + 1) % ADPCM_CHANNELS;
        r as i32
    }

    /// Handles one RPC call; `arg(i)` reads send-data word `i`,
    /// `read32(addr)` reads IOP RAM. `None` = function not served.
    pub fn call(
        &mut self,
        func: u32,
        arg: impl Fn(u32) -> u32,
        read32: impl Fn(u32) -> u32,
    ) -> Option<Vec<u32>> {
        let ret: i32 = match func {
            F_INIT => {
                if !self.initialized {
                    self.initialized = true;
                    self.playing = false;
                    self.set_format(48000, 16, 2);
                }
                0
            }
            F_QUIT => {
                self.initialized = false;
                self.playing = false;
                0
            }
            F_FORMAT_OK => Self::format_ok(arg(0), arg(1), arg(2)) as i32,
            F_SET_FORMAT => self.set_format(arg(0), arg(1), arg(2)),
            F_PLAY_AUDIO => self.play_audio(arg(0) as i32),
            // The real server blocks until the ring has room; an HLE RPC
            // cannot block, so only the argument check is kept.
            F_WAIT_AUDIO => {
                if self.ring < arg(0) as i32 as i64 {
                    ERR_ARGS
                } else {
                    0
                }
            }
            F_STOP_AUDIO => {
                self.playing = false;
                self.threshold = 0;
                0
            }
            F_SET_VOLUME => {
                self.volume = arg(0) as i32;
                0
            }
            F_SET_THRESHOLD => {
                let amount = arg(0) as i32;
                if amount as i64 > self.ring / 2 {
                    ERR_ARGS
                } else {
                    self.threshold = amount;
                    0
                }
            }
            F_INIT_ADPCM => 0,
            F_LOAD_ADPCM => {
                let (addr, size, id) = (arg(0), arg(1), arg(2));
                // Only touch RAM for a sample that is not loaded yet.
                let (h1, h2) = if self.samples.iter().any(|s| s.id == id) {
                    (0, 0)
                } else {
                    (read32(addr.wrapping_add(4)), read32(addr.wrapping_add(8)))
                };
                return Some(self.load_adpcm(id, size, h1, h2));
            }
            F_PLAY_ADPCM => self.play_adpcm(arg(0), arg(1)),
            F_SET_ADPCM_VOL => {
                if arg(0) > ADPCM_CHANNELS {
                    ERR_ARGS
                } else {
                    0
                }
            }
            F_AVAILABLE => self.available() as i32,
            F_QUEUED => self.queued() as i32,
            F_FREE_ADPCM => {
                let id = arg(0);
                self.samples.retain(|s| s.id != id);
                0
            }
            F_IS_ADPCM_PLAYING => 0,
            0x09..=0x0e | 0x11..=0x15 => return None,
            _ => -1,
        };
        Some(vec![ret as u32])
    }

    /// One NTSC VSync of SPU2 consumption: whole 512-sample blocks move the
    /// read head by `feed`, wrapping like the IOP play thread (it reads on
    /// regardless of the write position). The accumulator runs while
    /// stopped, the head does not.
    pub fn vsync(&mut self) {
        self.acc += VSYNC_UNITS;
        while self.acc >= BLOCK_UNITS {
            self.acc -= BLOCK_UNITS;
            if self.initialized && self.playing {
                self.readpos += self.feed;
                if self.readpos >= self.ring {
                    self.readpos = 0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(a: &mut Audsrv, func: u32, args: &[u32]) -> Vec<u32> {
        a.call(func, |i| args.get(i as usize).copied().unwrap_or(0), |_| 0)
            .unwrap()
    }

    fn ret(a: &mut Audsrv, func: u32, args: &[u32]) -> i32 {
        call(a, func, args)[0] as i32
    }

    fn inited() -> Audsrv {
        let mut a = Audsrv::default();
        assert_eq!(ret(&mut a, F_INIT, &[]), 0);
        a
    }

    #[test]
    fn init_defaults() {
        let a = inited();
        // 48000/16/2: (512*48000/48000) << 2 = 2048; ring 20480; read 10240.
        assert_eq!(
            (a.feed, a.ring, a.writepos, a.readpos),
            (2048, 20480, 0, 10240)
        );
        assert_eq!((a.available(), a.queued()), (10240, 10240));
        assert!(a.initialized && !a.playing);
    }

    #[test]
    fn init_twice_keeps_state_and_quit_clears() {
        let mut a = inited();
        ret(&mut a, F_PLAY_AUDIO, &[100]);
        assert!(a.playing);
        assert_eq!(ret(&mut a, F_INIT, &[]), 0);
        assert!(a.playing && a.writepos == 100);
        ret(&mut a, F_QUIT, &[]);
        assert!(!a.initialized && !a.playing);
    }

    #[test]
    fn set_format_and_format_ok() {
        let mut a = inited();
        // (512*44100/48000) = 470 (470.4), << 2 = 1880; ring 18800; 9400.
        assert_eq!(ret(&mut a, F_SET_FORMAT, &[44100, 16, 2]), 0);
        assert_eq!(
            (a.feed, a.ring, a.readpos, a.writepos),
            (1880, 18800, 9400, 0)
        );
        // 11025/8/1: 512*11025/48000 = 117 (117.6), shift 0.
        assert_eq!(ret(&mut a, F_SET_FORMAT, &[11025, 8, 1]), 0);
        assert_eq!((a.feed, a.ring, a.readpos), (117, 1170, 585 & !3));
        assert_eq!(ret(&mut a, F_SET_FORMAT, &[44100, 8, 2]), -3);
        assert_eq!(ret(&mut a, F_SET_FORMAT, &[8000, 16, 2]), -3);
        assert_eq!(a.feed, 117, "failed set_format changes nothing");
        assert_eq!(ret(&mut a, F_FORMAT_OK, &[48000, 16, 1]), 1);
        assert_eq!(ret(&mut a, F_FORMAT_OK, &[48000, 8, 1]), 0);
        assert_eq!(ret(&mut a, F_FORMAT_OK, &[12000, 16, 2]), 1);
        assert_eq!(ret(&mut a, F_FORMAT_OK, &[12000, 16, 1]), 0);
    }

    #[test]
    fn play_before_init_is_not_initialized() {
        let mut a = Audsrv::default();
        assert_eq!(ret(&mut a, F_PLAY_AUDIO, &[512]), -1);
        assert!(!a.playing);
    }

    #[test]
    fn play_accepts_min_of_len_and_available_and_wraps() {
        let mut a = inited();
        assert_eq!(ret(&mut a, F_PLAY_AUDIO, &[4096]), 4096);
        assert!(a.playing);
        assert_eq!((a.writepos, a.available(), a.queued()), (4096, 6144, 14336));
        // Only 6144 free: a request for 100000 gets 6144, writepos = 10240.
        assert_eq!(ret(&mut a, F_PLAY_AUDIO, &[100_000]), 6144);
        assert_eq!(a.writepos, 10240);
        assert_eq!(a.available(), 0);
        assert_eq!(ret(&mut a, F_PLAY_AUDIO, &[16]), 0);
        // Negative length accepts nothing.
        assert_eq!(ret(&mut a, F_PLAY_AUDIO, &[-5i32 as u32]), 0);
        assert_eq!(a.bytes_accepted, 4096 + 6144);
        // Wrap: move the read head to 4000, write head to 20000, add 1000.
        a.readpos = 4000;
        a.writepos = 20000;
        // available = 20480 - (20000-4000) = 4480; accept 1000 -> 21000 % 20480.
        assert_eq!(a.available(), 4480);
        assert_eq!(ret(&mut a, F_PLAY_AUDIO, &[1000]), 1000);
        assert_eq!(a.writepos, 520);
        // queued with writepos < readpos: 20480 - (4000-520) = 17000.
        assert_eq!(a.queued(), 17000);
    }

    #[test]
    fn play_exactly_to_ring_end_wraps_to_zero() {
        let mut a = inited();
        a.readpos = 20000;
        a.writepos = 19000;
        // available = 1000; write 1000 -> 20000, not the ring end.
        assert_eq!(ret(&mut a, F_PLAY_AUDIO, &[1000]), 1000);
        assert_eq!(a.writepos, 20000);
        a.readpos = 20480 - 4;
        a.writepos = 20000;
        // available 476; 20000 + 476 = 20476, still below 20480.
        assert_eq!(ret(&mut a, F_PLAY_AUDIO, &[1000]), 476);
        assert_eq!(a.writepos, 20476);
        // writepos > readpos: available = 20480 - (20476-20476)... equal -> 0.
        a.readpos = 100;
        a.writepos = 20380;
        // available = 20480 - 20280 = 200; 20380 + 100 = 20480 -> 0.
        assert_eq!(ret(&mut a, F_PLAY_AUDIO, &[100]), 100);
        assert_eq!(a.writepos, 0);
    }

    #[test]
    fn wait_and_threshold_args() {
        let mut a = inited();
        assert_eq!(ret(&mut a, F_WAIT_AUDIO, &[20481]), 5);
        assert_eq!(ret(&mut a, F_WAIT_AUDIO, &[20480]), 0);
        assert_eq!(ret(&mut a, F_WAIT_AUDIO, &[512]), 0);
        // ring/2 = 10240.
        assert_eq!(ret(&mut a, F_SET_THRESHOLD, &[10241]), 5);
        assert_eq!(a.threshold, 0);
        assert_eq!(ret(&mut a, F_SET_THRESHOLD, &[10240]), 0);
        assert_eq!(a.threshold, 10240);
        assert_eq!(ret(&mut a, F_SET_VOLUME, &[0x3fff]), 0);
        assert_eq!(a.volume, 0x3fff);
        ret(&mut a, F_PLAY_AUDIO, &[8]);
        assert_eq!(ret(&mut a, F_STOP_AUDIO, &[]), 0);
        assert!(!a.playing);
        assert_eq!(a.threshold, 0);
    }

    #[test]
    fn available_and_queued_calls() {
        let mut a = inited();
        assert_eq!(ret(&mut a, F_AVAILABLE, &[]), 10240);
        assert_eq!(ret(&mut a, F_QUEUED, &[]), 10240);
    }

    #[test]
    fn vsync_drain_30_vsyncs_is_46_blocks() {
        let mut a = inited();
        ret(&mut a, F_PLAY_AUDIO, &[0]);
        assert!(a.playing);
        for _ in 0..30 {
            a.vsync();
        }
        // 30 * 48048 = 1_441_440 units; / 30720 = 46.92 -> 46 blocks.
        // Head: 10240 + 2048k hits 20480 at k=5 -> 0. Then 41 more blocks
        // with a period of 10 (0..18432, 20480 -> 0): 41 mod 10 = 1 -> 2048.
        assert_eq!(a.readpos, 2048);
        // Remainder 1_441_440 - 46*30720 = 28_320 units carries over: one
        // more VSync (+48048 = 76_368 -> 2 blocks, rest 14_928) -> 6144.
        a.vsync();
        assert_eq!(a.readpos, 6144);
    }

    #[test]
    fn vsync_does_not_drain_when_stopped() {
        let mut a = inited();
        for _ in 0..30 {
            a.vsync();
        }
        assert_eq!(a.readpos, 10240);
        // Accumulator kept running: starting now, the carried fraction still
        // yields the 31st VSync's 2 blocks (see above).
        ret(&mut a, F_PLAY_AUDIO, &[0]);
        a.vsync();
        assert_eq!(a.readpos, 10240 + 2 * 2048);
        // Stop: head frozen.
        ret(&mut a, F_STOP_AUDIO, &[]);
        for _ in 0..10 {
            a.vsync();
        }
        assert_eq!(a.readpos, 14336);
    }

    #[test]
    fn adpcm_load_reads_header_and_reloads() {
        let mut a = inited();
        // h1: loop 1 (bits 16..24), channels 2 (bits 8..16); h2 = pitch 0x1000.
        assert_eq!(
            a.load_adpcm(7, 16 + 4096, 0x0001_0200, 0x1000),
            [0, 0x1000, 1, 2]
        );
        assert_eq!(a.next_spu_addr, 0x5010 + 4096);
        // Same id again: stored values, header words ignored, no space used.
        assert_eq!(a.load_adpcm(7, 99999, 0, 0), [0, 0x1000, 1, 2]);
        assert_eq!(a.next_spu_addr, 0x5010 + 4096);
        assert_eq!(a.samples.len(), 1);
    }

    #[test]
    fn adpcm_out_of_memory() {
        let mut a = inited();
        // Free = 2097152 - 0x5010 (20496) = 2076656; sample data = size-16.
        assert_eq!(a.load_adpcm(1, 16 + 2_076_656, 0, 0)[0], 0);
        assert_eq!(a.load_adpcm(2, 17, 0, 0), [(-4i32) as u32]);
        assert_eq!(a.load_adpcm(3, 15, 0, 0), [(-4i32) as u32]);
        assert_eq!(a.load_adpcm(3, 16, 0, 0)[0], 0); // empty data fits
    }

    #[test]
    fn adpcm_list_is_capped() {
        let mut a = inited();
        for id in 0..MAX_SAMPLES as u32 {
            assert_eq!(a.load_adpcm(id, 16, 0, 0)[0], 0);
        }
        assert_eq!(a.load_adpcm(5000, 16, 0, 0), [(-4i32) as u32]);
    }

    #[test]
    fn adpcm_play_playing_free() {
        let mut a = inited();
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[3, 9]), 5, "not loaded");
        a.load_adpcm(9, 32, 0, 0);
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[3, 9]), 3);
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[23, 9]), 23);
        // Any channel: round robin 0, 1, ...
        let any = -1i32 as u32;
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[any, 9]), 0);
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[any, 9]), 1);
        // Out-of-range channel behaves as "any" too, never panics.
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[24, 9]), 2);
        a.next_channel = 23;
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[any, 9]), 23);
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[any, 9]), 0);
        assert_eq!(ret(&mut a, F_IS_ADPCM_PLAYING, &[0, 9]), 0);
        assert_eq!(ret(&mut a, F_FREE_ADPCM, &[9]), 0);
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[3, 9]), 5);
        assert_eq!(ret(&mut a, F_FREE_ADPCM, &[9]), 0);
        assert_eq!(ret(&mut a, F_INIT_ADPCM, &[]), 0);
        assert_eq!(ret(&mut a, F_SET_ADPCM_VOL, &[24, 1, 1]), 0);
        assert_eq!(ret(&mut a, F_SET_ADPCM_VOL, &[25, 1, 1]), 5);
    }

    #[test]
    fn cd_unserved_and_unknown_is_minus_one() {
        let mut a = inited();
        for f in (0x09..=0x0e).chain(0x11..=0x15) {
            assert!(a.call(f, |_| 0, |_| 0).is_none(), "{f:#x}");
        }
        assert_eq!(ret(&mut a, 0x40, &[]), -1);
        assert_eq!(ret(&mut a, 0x0f, &[]), -1);
    }
}
