// SPDX-License-Identifier: GPL-3.0-or-later
//! HLE of the IOP audio server "audsrv" (RPC server [`SID_AUDSRV`], DECISIONS
//! D71, D75): a ring buffer holding the PCM bytes a game streams, drained by
//! the SPU2 block clock (guest VSyncs) into 48 kHz stereo s16 frames
//! ([`Audsrv::take_output`]), plus the IOP → EE fill-buffer callback (an RPC
//! call to the EE-side server the EE library registers).
//!
//! Protocol facts (function numbers, error codes, supported formats, ring
//! sizing, the SPU2 block rate, the upsampling rule, the callback RPC) come
//! from ps2sdk `ee/rpc/audsrv` and `iop/sound/audsrv` (LGPL-2) and the SIF RPC
//! packet layouts from `common/include/sifrpc-common.h` (AFL-2.0): facts
//! only, no code copied; see CREDITS.md.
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
const ERR_NO_MORE_CHANNELS: i32 = 7;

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
const SPU_SIZE: i64 = crate::spu2::RAM_BYTES as i64;
/// audsrv plays its ADPCM voices on SPU2 core 1.
const ADPCM_CORE: usize = 1;
/// Most ADPCM samples tracked at once.
const MAX_SAMPLES: usize = 1024;
/// ADPCM voices.
const ADPCM_CHANNELS: u32 = crate::spu2::VOICES as u32;
/// The SPU2 consumes blocks of 512 samples at 48000 Hz.
const BLOCK_SAMPLES: u64 = 512;
/// Frames per SPU2 block (D122: libsd streams this many per block).
pub const BLOCK_FRAMES: u32 = BLOCK_SAMPLES as u32;
/// Per NTSC VSync (1001/60000 s): 48000 * 1001 / 60000 = 800.8 samples,
/// kept exact in units of 1/60 sample (800.8 * 60 = 48048).
const VSYNC_UNITS: u64 = 48048;
const BLOCK_UNITS: u64 = BLOCK_SAMPLES * 60;
/// Output sample rate (SPU2): every rendered frame is 48 kHz stereo s16.
pub const OUT_RATE: u32 = 48000;
/// Most output frames kept for [`Audsrv::take_output`] (10 s); older ones
/// are dropped.
pub const MAX_OUT_FRAMES: usize = 10 * OUT_RATE as usize;
/// Largest SPU2 volume (SET_VOLUME takes the raw value).
pub const MAX_VOLUME: i32 = 0x3fff;

/// EE-side callback functions (IOP → EE RPC on [`SID_AUDSRV`]).
pub const CB_FILLBUF: u32 = 1;
pub const CB_CDDA: u32 = 2;
/// Placeholder IOP addresses of the HLE's callback client data and packet
/// (the EE only echoes them back; nothing is stored there).
pub const CB_CLIENT: u32 = 0x0001_F000;
pub const CB_PKT: u32 = 0x0001_F100;

/// State of the HLE's RPC client binding the EE-side callback server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CbClient {
    /// Not bound (before INIT, after QUIT).
    #[default]
    Unbound,
    /// A BIND packet is on its way; waiting for the EE's RPC_END.
    Binding,
    /// The EE had no server yet: bind again at the next VSync.
    Retry,
    /// Bound to the EE server data at this EE address.
    Bound(u32),
}

/// A loaded ADPCM sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub id: u32,
    pub pitch: u32,
    pub loop_: u32,
    pub channels: u32,
    /// Data bytes (size without the 16-byte header).
    pub size: i64,
    /// Sound RAM address of the data.
    pub spu2_addr: i64,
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
    /// Total bytes accepted by PLAY_AUDIO.
    pub bytes_accepted: u64,
    /// Loaded samples in load order (the last one ends the used sound RAM).
    pub samples: Vec<Sample>,
    /// The SPU2 the ADPCM voices play on (D76).
    pub spu: crate::spu2::Spu2,
    /// VSync accumulator in 1/60 sample units.
    acc: u64,
    /// Current format (freq, bits, channels).
    pub format: (u32, u32, u32),
    /// The ring buffer bytes (`ring` long).
    pub buf: Vec<u8>,
    /// Keep rendered frames for [`Audsrv::take_output`] (set by a sink).
    pub capture: bool,
    /// Rendered interleaved L/R samples not taken yet.
    out: std::collections::VecDeque<i16>,
    /// IOP → EE callback client.
    pub cb: CbClient,
    /// A fill-buffer callback call is in flight.
    pub cb_in_flight: bool,
    /// Callback calls sent so far.
    pub cb_calls: u64,
    rpc_id: u32,
    /// IOP → EE packets to queue (drained by [`Audsrv::take_packets`]).
    outbox: Vec<Vec<u8>>,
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
            spu: crate::spu2::Spu2::default(),
            acc: 0,
            format: (0, 0, 0),
            buf: Vec::new(),
            capture: false,
            out: std::collections::VecDeque::new(),
            cb: CbClient::Unbound,
            cb_in_flight: false,
            cb_calls: 0,
            rpc_id: 0,
            outbox: Vec::new(),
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
        self.format = (freq, bits, ch);
        self.buf = vec![0; self.ring as usize];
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

    /// Accepts min(len, available) bytes; `byte(k)` = k-th data byte.
    fn play_audio(&mut self, len: i32, byte: impl Fn(u32) -> u8) -> i32 {
        if !self.initialized {
            return -ERR_NOT_INITIALIZED;
        }
        self.playing = true;
        let n = (len.max(0) as i64).min(self.available());
        if self.ring > 0 {
            for k in 0..n {
                self.buf[((self.writepos + k) % self.ring) as usize] = byte(k as u32);
            }
            self.writepos = (self.writepos + n) % self.ring;
        }
        self.bytes_accepted += n as u64;
        n as i32
    }

    /// Frames rendered and not taken yet are returned as interleaved L/R
    /// 48 kHz s16 samples.
    pub fn take_output(&mut self) -> Vec<i16> {
        self.out.drain(..).collect()
    }

    /// What survives an IOP reboot: the host sink (capture flag, frames not
    /// taken yet) and the block clock, so the output timeline stays equal to
    /// guest time. The server itself starts over (not initialised, unbound).
    pub fn after_iop_reboot(self) -> Audsrv {
        Audsrv {
            capture: self.capture,
            out: self.out,
            acc: self.acc,
            ..Audsrv::default()
        }
    }

    /// IOP → EE packets produced since the last call (queue them in order).
    pub fn take_packets(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.outbox)
    }

    fn send_bind(&mut self) {
        self.rpc_id = self.rpc_id.wrapping_add(1);
        // Bind packet: rec_id, pkt_addr, rpc_id, cd, sid.
        self.outbox.push(crate::iop::packet(
            crate::iop::SIF_CMD_RPC_BIND,
            &[0, CB_PKT, self.rpc_id, CB_CLIENT, SID_AUDSRV],
        ));
        self.cb = CbClient::Binding;
    }

    fn send_callback(&mut self, sd: u32, func: u32) {
        self.rpc_id = self.rpc_id.wrapping_add(1);
        // Call packet: rec_id, pkt_addr, rpc_id, cd, rpc_number, send_size,
        // recvbuf, recv_size, rmode 1 (answer with an RPC_END command), sd.
        self.outbox.push(crate::iop::packet(
            crate::iop::SIF_CMD_RPC_CALL,
            &[0, CB_PKT, self.rpc_id, CB_CLIENT, func, 0, 0, 0, 1, sd],
        ));
        self.cb_in_flight = true;
        self.cb_calls += 1;
    }

    /// The EE answered one of our packets with RPC_END (`cid` = word 8 =
    /// the command it ends, `sd` = word 9).
    pub fn rpc_end(&mut self, cid: u32, sd: u32) {
        match cid {
            crate::iop::SIF_CMD_RPC_BIND if self.cb == CbClient::Binding => {
                self.cb = if sd == 0 {
                    CbClient::Retry
                } else {
                    CbClient::Bound(sd)
                };
            }
            crate::iop::SIF_CMD_RPC_CALL => self.cb_in_flight = false,
            _ => {}
        }
    }

    /// Renders one 512-frame SPU2 block (zero-order hold to 48 kHz stereo)
    /// and advances the read head while playing.
    fn block(&mut self) {
        let active = self.initialized && self.playing && self.ring > 0;
        // The voices run whether or not anyone listens: ENDX timing is
        // guest-visible (IS_ADPCM_PLAYING, channel allocation).
        let voices: Vec<(i32, i32)> = if self.spu.busy() {
            (0..BLOCK_SAMPLES)
                .map(|_| self.spu.render_frame())
                .collect()
        } else {
            Vec::new()
        };
        if self.capture {
            let (freq, bits, ch) = self.format;
            let bpf = (bits / 8 * ch) as i64;
            let at = |i: i64| self.buf[((self.readpos + i) % self.ring) as usize];
            let sample = |i: i64| -> i32 {
                if bits == 8 {
                    at(i) as i32 * 257 - 32768
                } else {
                    i16::from_le_bytes([at(i), at(i + 1)]) as i32
                }
            };
            let vol = self.volume;
            for j in 0..BLOCK_SAMPLES as i64 {
                let (vl, vr) = voices.get(j as usize).copied().unwrap_or((0, 0));
                let (l, r) = if active {
                    let off = j * freq as i64 / OUT_RATE as i64 * bpf;
                    let l = sample(off);
                    let r = if ch == 2 {
                        sample(off + (bits / 8) as i64)
                    } else {
                        l
                    };
                    (l * vol / MAX_VOLUME, r * vol / MAX_VOLUME)
                } else {
                    (0, 0)
                };
                self.out.push_back((l + vl).clamp(-32768, 32767) as i16);
                self.out.push_back((r + vr).clamp(-32768, 32767) as i16);
            }
            let excess = self.out.len().saturating_sub(2 * MAX_OUT_FRAMES);
            self.out.drain(..excess);
        }
        if active {
            self.readpos += self.feed;
            if self.readpos >= self.ring {
                self.readpos = 0;
            }
        }
        if self.initialized && self.threshold > 0 && self.available() >= self.threshold as i64 {
            if let (CbClient::Bound(sd), false) = (self.cb, self.cb_in_flight) {
                self.send_callback(sd, CB_FILLBUF);
            }
        }
    }

    /// Registers a sample from its header words (`h1` = header word 1,
    /// `h2` = word 2 = pitch) and copies its data (`data(k)` = byte `k` of
    /// the whole buffer, header included) into sound RAM right after the
    /// last loaded sample. Returns the reply words.
    pub fn load_adpcm(
        &mut self,
        id: u32,
        size: u32,
        h1: u32,
        h2: u32,
        data: impl Fn(u32) -> u8,
    ) -> Vec<u32> {
        if let Some(s) = self.samples.iter().find(|s| s.id == id) {
            return vec![0, s.pitch, s.loop_, s.channels];
        }
        let addr = self
            .samples
            .last()
            .map_or(SPU_FIRST_FREE, |t| t.spu2_addr + t.size);
        let len = size as i64 - 16;
        if size < 16 || addr + len > SPU_SIZE || self.samples.len() >= MAX_SAMPLES {
            return vec![neg(ERR_OUT_OF_MEMORY)];
        }
        let s = Sample {
            id,
            pitch: h2,
            loop_: (h1 >> 16) & 0xFF,
            channels: (h1 >> 8) & 0xFF,
            size: len,
            spu2_addr: addr,
        };
        self.samples.push(s);
        let bytes: Vec<u8> = (0..len as u32).map(|k| data(16 + k)).collect();
        self.spu.write_ram(addr as u32, &bytes);
        vec![0, s.pitch, s.loop_, s.channels]
    }

    /// INIT_ADPCM: all 24 voices off at full volume, samples forgotten.
    fn init_adpcm(&mut self) {
        for v in 0..ADPCM_CHANNELS as usize {
            self.spu.key_off(ADPCM_CORE, 1 << v);
            self.spu
                .set_vol(ADPCM_CORE, v, MAX_VOLUME as u16, MAX_VOLUME as u16);
        }
        self.samples.clear();
    }

    /// PLAY_ADPCM: a free channel has its ENDX bit set; an invalid `ch`
    /// picks the first free voice from 1 up (voice 0 is never picked).
    fn play_adpcm(&mut self, ch: u32, id: u32) -> i32 {
        let Some(s) = self.samples.iter().find(|s| s.id == id).copied() else {
            return ERR_ARGS;
        };
        let endx = self.spu.endx[ADPCM_CORE];
        let c = ch as i32;
        let channel = if (0..ADPCM_CHANNELS as i32).contains(&c) {
            if endx & (1 << c) == 0 {
                return -ERR_NO_MORE_CHANNELS;
            }
            c as usize
        } else {
            match (1..ADPCM_CHANNELS as usize).find(|&v| endx & (1 << v) != 0) {
                Some(v) => v,
                None => return -ERR_NO_MORE_CHANNELS,
            }
        };
        self.spu.set_pitch(ADPCM_CORE, channel, s.pitch as u16);
        self.spu.set_ssa(ADPCM_CORE, channel, s.spu2_addr as u32);
        self.spu.key_on(ADPCM_CORE, 1 << channel);
        channel as i32
    }

    /// IS_ADPCM_PLAYING: 1 while voice `ch` has not ended and starts at the
    /// sample's address.
    fn is_adpcm_playing(&self, ch: u32, id: u32) -> i32 {
        // The server only rejects ch > 24; 24 and negative values read
        // other hardware there, here they are "not playing".
        if ch >= ADPCM_CHANNELS {
            return 0;
        }
        if self.spu.endx[ADPCM_CORE] & (1 << ch) != 0 {
            return 0;
        }
        match self.samples.iter().find(|s| s.id == id) {
            None => ERR_ARGS,
            Some(s) => (self.spu.voice(ADPCM_CORE, ch as usize).ssa as i64 == s.spu2_addr) as i32,
        }
    }

    /// SET_ADPCM_VOL: left/right in SPU2 units 0..0x3fff.
    fn set_adpcm_vol(&mut self, ch: u32, l: u32, r: u32) -> i32 {
        let ok = |v: u32| (0..=MAX_VOLUME).contains(&(v as i32));
        if !ok(l) || !ok(r) {
            return ERR_ARGS;
        }
        // The server does not check `ch`; out of range writes go nowhere.
        if ch < ADPCM_CHANNELS {
            self.spu
                .set_vol(ADPCM_CORE, ch as usize, l as u16, r as u16);
        }
        0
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
                    self.volume = MAX_VOLUME;
                    self.set_format(48000, 16, 2);
                }
                // The IOP binds the EE's callback server before answering.
                if matches!(self.cb, CbClient::Unbound | CbClient::Retry) {
                    self.send_bind();
                }
                0
            }
            F_QUIT => {
                self.initialized = false;
                self.playing = false;
                self.cb = CbClient::Unbound;
                self.cb_in_flight = false;
                0
            }
            F_FORMAT_OK => Self::format_ok(arg(0), arg(1), arg(2)) as i32,
            F_SET_FORMAT => self.set_format(arg(0), arg(1), arg(2)),
            // Send data: length word, then the PCM bytes.
            F_PLAY_AUDIO => {
                self.play_audio(arg(0) as i32, |k| (arg(1 + k / 4) >> (8 * (k % 4))) as u8)
            }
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
                let v = arg(0) as i32;
                if (0..=MAX_VOLUME).contains(&v) {
                    self.volume = v;
                    0
                } else {
                    ERR_ARGS
                }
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
            F_INIT_ADPCM => {
                self.init_adpcm();
                0
            }
            F_LOAD_ADPCM => {
                let (addr, size, id) = (arg(0), arg(1), arg(2));
                // Only touch RAM for a sample that is not loaded yet.
                let (h1, h2) = if self.samples.iter().any(|s| s.id == id) {
                    (0, 0)
                } else {
                    (read32(addr.wrapping_add(4)), read32(addr.wrapping_add(8)))
                };
                let byte = |k: u32| {
                    let a = addr.wrapping_add(k);
                    (read32(a & !3) >> (8 * (a & 3))) as u8
                };
                return Some(self.load_adpcm(id, size, h1, h2, byte));
            }
            F_PLAY_ADPCM => self.play_adpcm(arg(0), arg(1)),
            F_SET_ADPCM_VOL => self.set_adpcm_vol(arg(0), arg(1), arg(2)),
            F_AVAILABLE => self.available() as i32,
            F_QUEUED => self.queued() as i32,
            F_FREE_ADPCM => {
                let id = arg(0);
                self.samples.retain(|s| s.id != id);
                0
            }
            F_IS_ADPCM_PLAYING => self.is_adpcm_playing(arg(0), arg(1)),
            0x09..=0x0e | 0x11..=0x15 => return None,
            _ => -1,
        };
        Some(vec![ret as u32])
    }

    /// One NTSC VSync of SPU2 consumption: whole 512-sample blocks move the
    /// read head by `feed`, wrapping like the IOP play thread (it reads on
    /// regardless of the write position). The accumulator runs while
    /// stopped, the head does not. A failed callback bind is retried here.
    /// SPU2 blocks the next [`Audsrv::vsync`] renders.
    pub fn blocks_next_vsync(&self) -> u64 {
        (self.acc + VSYNC_UNITS) / BLOCK_UNITS
    }

    pub fn vsync(&mut self) {
        if self.cb == CbClient::Retry && self.initialized {
            self.send_bind();
        }
        self.acc += VSYNC_UNITS;
        while self.acc >= BLOCK_UNITS {
            self.acc -= BLOCK_UNITS;
            self.block();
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
    fn adpcm_load_reads_header_copies_data_and_reloads() {
        let mut a = inited();
        // h1: loop 1 (bits 16..24), channels 2 (bits 8..16); h2 = pitch 0x1000.
        let data = |k: u32| k as u8;
        assert_eq!(
            a.load_adpcm(7, 16 + 4096, 0x0001_0200, 0x1000, data),
            [0, 0x1000, 1, 2]
        );
        assert_eq!((a.samples[0].spu2_addr, a.samples[0].size), (0x5010, 4096));
        // Data (after the 16-byte header) lands at 0x5010.
        assert_eq!(a.spu.ram_byte(0x5010), 16);
        assert_eq!(a.spu.ram_byte(0x5010 + 4095), (4095 + 16) as u8);
        // Same id again: stored values, header words ignored, no space used.
        assert_eq!(a.load_adpcm(7, 99999, 0, 0, |_| 0), [0, 0x1000, 1, 2]);
        assert_eq!(a.samples.len(), 1);
        assert_eq!(a.spu.ram_byte(0x5010), 16);
        // The next sample follows the last one; freeing the last one makes
        // its space reusable, freeing an earlier one does not.
        a.load_adpcm(8, 16 + 32, 0, 0, |_| 0);
        assert_eq!(a.samples[1].spu2_addr, 0x5010 + 4096);
        ret(&mut a, F_FREE_ADPCM, &[8]);
        a.load_adpcm(9, 16 + 32, 0, 0, |_| 0);
        assert_eq!(a.samples[1].spu2_addr, 0x5010 + 4096);
        ret(&mut a, F_FREE_ADPCM, &[7]);
        a.load_adpcm(10, 16 + 32, 0, 0, |_| 0);
        assert_eq!(a.samples[1].spu2_addr, 0x5010 + 4096 + 32);
    }

    #[test]
    fn adpcm_out_of_memory() {
        let mut a = inited();
        // Free = 2097152 - 0x5010 (20496) = 2076656; sample data = size-16.
        assert_eq!(a.load_adpcm(1, 16 + 2_076_656, 0, 0, |_| 0)[0], 0);
        assert_eq!(a.load_adpcm(2, 17, 0, 0, |_| 0), [(-4i32) as u32]);
        assert_eq!(a.load_adpcm(3, 15, 0, 0, |_| 0), [(-4i32) as u32]);
        assert_eq!(a.load_adpcm(3, 16, 0, 0, |_| 0)[0], 0); // empty data fits
    }

    #[test]
    fn adpcm_list_is_capped() {
        let mut a = inited();
        for id in 0..MAX_SAMPLES as u32 {
            assert_eq!(a.load_adpcm(id, 16, 0, 0, |_| 0)[0], 0);
        }
        assert_eq!(a.load_adpcm(5000, 16, 0, 0, |_| 0), [(-4i32) as u32]);
    }

    /// One 16-byte block: filter 0, shift 0, every nibble 1 (= 4096),
    /// with loop flags `flags`.
    fn ones_block(flags: u8) -> [u8; 16] {
        let mut b = [0x11u8; 16];
        b[0] = 0;
        b[1] = flags;
        b
    }

    /// Loads sample `id` = header + `blocks`, pitch 0x1000.
    fn load_blocks(a: &mut Audsrv, id: u32, blocks: &[[u8; 16]]) {
        let mut buf = vec![0u8; 16];
        buf.extend(blocks.iter().flatten());
        let n = buf.len() as u32;
        assert_eq!(a.load_adpcm(id, n, 0, 0x1000, |k| buf[k as usize])[0], 0);
    }

    #[test]
    fn adpcm_play_playing_free() {
        use crate::spu2::{FLAG_END, FLAG_REPEAT};
        let mut a = inited();
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[3, 9]), 5, "not loaded");
        // 9: one block that ends; 10: one block that repeats forever.
        load_blocks(&mut a, 9, &[ones_block(FLAG_END)]);
        load_blocks(&mut a, 10, &[ones_block(FLAG_END | FLAG_REPEAT)]);
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[3, 9]), 3);
        assert_eq!(ret(&mut a, F_IS_ADPCM_PLAYING, &[3, 9]), 1);
        assert_eq!(ret(&mut a, F_IS_ADPCM_PLAYING, &[3, 10]), 0, "other sample");
        assert_eq!(ret(&mut a, F_IS_ADPCM_PLAYING, &[3, 77]), 5, "unknown id");
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[3, 9]), -7, "channel busy");
        // Any channel: the first free voice from 1 up (0 is never picked).
        let any = -1i32 as u32;
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[any, 10]), 1);
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[any, 10]), 2);
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[24, 10]), 4, "24 = any");
        // 28 samples at 48 kHz end within the first block (512 frames).
        a.vsync();
        assert_eq!(ret(&mut a, F_IS_ADPCM_PLAYING, &[3, 9]), 0, "ended");
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[3, 9]), 3, "free again");
        // A repeating sample sets ENDX at every loop end: free for audsrv.
        assert_eq!(ret(&mut a, F_IS_ADPCM_PLAYING, &[1, 10]), 0);
        assert!(a.spu.voice(1, 1).active, "still sounding");
        // Fill every voice: 0 is free but never picked automatically.
        for v in 1..24 {
            ret(&mut a, F_PLAY_ADPCM, &[v, 10]);
        }
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[any, 10]), -7);
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[0, 10]), 0);
        assert_eq!(ret(&mut a, F_IS_ADPCM_PLAYING, &[25, 10]), 0);
        // Volume range, then INIT_ADPCM: voices off, full volume, no samples.
        assert_eq!(ret(&mut a, F_SET_ADPCM_VOL, &[5, 0x1000, 0x3fff]), 0);
        assert_eq!(a.spu.voice(1, 5).voll, 0x1000);
        assert_eq!(ret(&mut a, F_SET_ADPCM_VOL, &[5, 0x4000, 0]), 5);
        assert_eq!(ret(&mut a, F_SET_ADPCM_VOL, &[5, 0, -1i32 as u32]), 5);
        assert_eq!(ret(&mut a, F_SET_ADPCM_VOL, &[99, 1, 1]), 0, "ch unchecked");
        assert_eq!(ret(&mut a, F_INIT_ADPCM, &[]), 0);
        assert!(!a.spu.any_active());
        assert_eq!(a.spu.voice(1, 5).voll, 0x3fff);
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[3, 9]), 5, "samples forgotten");
        assert_eq!(ret(&mut a, F_FREE_ADPCM, &[9]), 0);
    }

    #[test]
    fn adpcm_voices_mix_into_the_output() {
        use crate::spu2::FLAG_END;
        let mut a = inited();
        a.capture = true;
        // Two blocks of 4096 (56 frames), left at half volume.
        load_blocks(&mut a, 1, &[ones_block(0), ones_block(FLAG_END)]);
        ret(&mut a, F_SET_ADPCM_VOL, &[2, 0x2000, 0x3fff]);
        assert_eq!(ret(&mut a, F_PLAY_ADPCM, &[2, 1]), 2);
        a.vsync(); // one 512-frame block (acc 800.8 ≥ 512)
        let out = a.take_output();
        assert_eq!(out.len(), 2 * 512);
        // PCM stream not playing → only the voice: 4096·0x4000>>15 = 2048,
        // 4096·0x7ffe>>15 = 4095, for 56 frames, then silence.
        assert!(out[..112].chunks(2).all(|f| f == [2048, 4095]));
        assert!(out[112..].iter().all(|&x| x == 0));
        // PCM + voice add and clamp: a full-scale stream plus the voice.
        load_blocks(&mut a, 2, &[ones_block(FLAG_END)]);
        ret(&mut a, F_PLAY_ADPCM, &[2, 2]);
        let pcm: Vec<u32> = std::iter::once(8192)
            .chain(std::iter::repeat_n(0x7fff_7fff, 2048))
            .collect();
        ret(&mut a, F_PLAY_AUDIO, &pcm);
        // The read head starts mid-ring (zeros), so move it to our data.
        a.readpos = 0;
        a.vsync();
        a.vsync();
        let out = a.take_output();
        let n = out.len();
        assert!(n >= 1024);
        assert_eq!(&out[..2], &[32767, 32767], "clamped");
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

    fn words(p: &[u8]) -> Vec<u32> {
        p.chunks(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect()
    }

    /// PLAY_AUDIO with real bytes (length word + data, as the EE client sends).
    fn play(a: &mut Audsrv, data: &[u8]) -> i32 {
        let mut w = vec![data.len() as u32];
        let mut d = data.to_vec();
        d.resize(data.len().div_ceil(4) * 4, 0);
        w.extend(
            d.chunks(4)
                .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])),
        );
        ret(a, F_PLAY_AUDIO, &w)
    }

    fn frames(a: &mut Audsrv) -> Vec<(i16, i16)> {
        a.take_output().chunks(2).map(|c| (c[0], c[1])).collect()
    }

    #[test]
    fn pcm_48k_stereo_is_copied_after_the_five_block_lead() {
        let mut a = inited();
        a.capture = true;
        // 10240 bytes = 2560 frames: frame i = (i, -i).
        let mut data = Vec::new();
        for i in 0..2560i16 {
            data.extend_from_slice(&i.to_le_bytes());
            data.extend_from_slice(&(-i).to_le_bytes());
        }
        assert_eq!(play(&mut a, &data), 10240);
        // The read head starts 5 feeds ahead: 5 blocks of the zeroed ring.
        for _ in 0..5 {
            a.block();
        }
        assert!(frames(&mut a).iter().all(|&f| f == (0, 0)));
        assert_eq!(a.readpos, 0, "wrapped at the ring end");
        a.block();
        let f = frames(&mut a);
        assert_eq!(f.len(), 512);
        assert_eq!((f[0], f[1], f[511]), ((0, 0), (1, -1), (511, -511)));
        a.block();
        assert_eq!(frames(&mut a)[0], (512, -512));
    }

    #[test]
    fn pcm_44k_uses_zero_order_hold() {
        let mut a = inited();
        a.capture = true;
        assert_eq!(ret(&mut a, F_SET_FORMAT, &[44100, 16, 2]), 0);
        let mut data = Vec::new();
        for i in 0..470i16 {
            data.extend_from_slice(&i.to_le_bytes());
            data.extend_from_slice(&(1000 + i).to_le_bytes());
        }
        assert_eq!(play(&mut a, &data), 1880);
        a.readpos = 0; // read where the data landed
        a.block();
        let f = frames(&mut a);
        // Source sample floor(j * 44100 / 48000) (ps2sdk 44.1 kHz table).
        assert_eq!(f[320], (294, 1294));
        assert_eq!(f[321], (294, 1294));
        assert_eq!(f[322], (295, 1295));
        assert_eq!(f[511], (469, 1469));
        assert_eq!(a.readpos, 1880, "one feed consumed");
    }

    #[test]
    fn pcm_8bit_mono_converts_and_duplicates() {
        let mut a = inited();
        a.capture = true;
        assert_eq!(ret(&mut a, F_SET_FORMAT, &[48000, 16, 1]), 0);
        // 16-bit mono first: left == right.
        play(&mut a, &[0x34, 0x12, 0xff, 0xff]);
        a.readpos = 0;
        a.block();
        let f = frames(&mut a);
        assert_eq!((f[0], f[1]), ((0x1234, 0x1234), (-1, -1)));
        assert_eq!(ret(&mut a, F_SET_FORMAT, &[11025, 8, 1]), 0);
        play(&mut a, &[0, 255, 128]);
        a.readpos = 0;
        a.block();
        let f = frames(&mut a);
        // floor(j * 11025 / 48000): j 0..4 -> sample 0, j 5..8 -> 1, 9 -> 2.
        assert_eq!(f[0], (-32768, -32768));
        assert_eq!(f[4], (-32768, -32768));
        assert_eq!(f[5], (32767, 32767));
        assert_eq!(f[9], (128, 128));
    }

    #[test]
    fn volume_scales_and_rejects_out_of_range() {
        let mut a = inited();
        a.capture = true;
        assert_eq!(a.volume, MAX_VOLUME, "INIT sets full volume");
        assert_eq!(ret(&mut a, F_SET_VOLUME, &[0x4000]), 5);
        assert_eq!(ret(&mut a, F_SET_VOLUME, &[-1i32 as u32]), 5);
        assert_eq!(a.volume, MAX_VOLUME);
        assert_eq!(ret(&mut a, F_SET_VOLUME, &[0x2000]), 0);
        play(&mut a, &[0x00, 0x40, 0x00, 0xc0]); // (16384, -16384)
        a.readpos = 0;
        a.block();
        // 16384 * 0x2000 / 0x3fff = 8192.5 -> 8192 (truncating division).
        assert_eq!(frames(&mut a)[0], (8192, -8192));
    }

    #[test]
    fn silence_keeps_the_timeline_and_output_is_capped() {
        let mut a = Audsrv {
            capture: true,
            ..Default::default()
        };
        for _ in 0..30 {
            a.vsync();
        }
        // 46 blocks (see vsync_drain_30_vsyncs_is_46_blocks), all silent,
        // even before INIT.
        let out = a.take_output();
        assert_eq!(out.len(), 46 * 512 * 2);
        assert!(out.iter().all(|&s| s == 0));
        // Without capture nothing is kept.
        let mut b = inited();
        b.vsync();
        assert!(b.take_output().is_empty());
        // Cap: never more than MAX_OUT_FRAMES frames buffered.
        for _ in 0..(MAX_OUT_FRAMES / 512 + 3) {
            a.block();
        }
        assert_eq!(a.take_output().len(), 2 * MAX_OUT_FRAMES);
    }

    #[test]
    fn fill_buffer_callback_binds_retries_and_calls_one_at_a_time() {
        let mut a = inited();
        let bind = a.take_packets();
        assert_eq!(bind.len(), 1);
        let w = words(&bind[0]);
        assert_eq!(w[0], 36, "psize");
        assert_eq!(w[2], crate::iop::SIF_CMD_RPC_BIND);
        assert_eq!((w[4], w[5], w[7], w[8]), (0, CB_PKT, CB_CLIENT, SID_AUDSRV));
        assert_eq!(a.cb, CbClient::Binding);
        // A second INIT while binding sends nothing new.
        ret(&mut a, F_INIT, &[]);
        assert!(a.take_packets().is_empty());
        // No EE server yet: retried at the next VSync.
        a.rpc_end(crate::iop::SIF_CMD_RPC_BIND, 0);
        assert_eq!(a.cb, CbClient::Retry);
        a.vsync();
        assert_eq!(words(&a.take_packets()[0])[2], crate::iop::SIF_CMD_RPC_BIND);
        a.rpc_end(crate::iop::SIF_CMD_RPC_BIND, 0x0012_3450);
        assert_eq!(a.cb, CbClient::Bound(0x0012_3450));
        // Threshold 2048, playing: available (10240) >= 2048 after a block.
        assert_eq!(ret(&mut a, F_SET_THRESHOLD, &[2048]), 0);
        play(&mut a, &[]);
        a.block();
        let p = a.take_packets();
        assert_eq!(p.len(), 1);
        let w = words(&p[0]);
        assert_eq!(w[0], 56);
        assert_eq!(w[2], crate::iop::SIF_CMD_RPC_CALL);
        assert_eq!(&w[7..14], &[CB_CLIENT, CB_FILLBUF, 0, 0, 0, 1, 0x0012_3450]);
        // In flight: the next blocks send nothing until the EE's RPC_END.
        a.block();
        a.block();
        assert!(a.take_packets().is_empty());
        a.rpc_end(crate::iop::SIF_CMD_RPC_CALL, 0);
        a.block();
        assert_eq!(a.take_packets().len(), 1);
        assert_eq!(a.cb_calls, 2);
        // Below the threshold: no call.
        a.rpc_end(crate::iop::SIF_CMD_RPC_CALL, 0);
        a.writepos = a.readpos - 4; // available 4
        a.playing = false;
        a.block();
        assert!(a.take_packets().is_empty());
        // QUIT forgets the binding; STOP clears the threshold.
        ret(&mut a, F_QUIT, &[]);
        assert_eq!(a.cb, CbClient::Unbound);
    }

    #[test]
    fn reboot_keeps_sink_and_clock() {
        let mut a = inited();
        a.capture = true;
        a.vsync(); // 1 block, 16_128 units carried
        let b = a.after_iop_reboot();
        assert!(b.capture && !b.initialized && b.cb == CbClient::Unbound);
        assert_eq!(b.acc, 48048 - 30720);
        let mut b = b;
        assert_eq!(b.take_output().len(), 1024, "frames not taken survive");
    }
}
