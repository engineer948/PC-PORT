// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal SPU2 voice model (DECISIONS D76, SCHEDULE 15): 2 MiB sound RAM,
//! 2 cores × 24 voices playing PS-ADPCM, pitch counter, fixed L/R volume,
//! KON/KOFF and the ENDX flags. Rendered at the SPU2's own 48 kHz rate.
//!
//! Hardware facts (ADPCM block layout, the five prediction filters, the
//! shift > 12 rule, loop flags, pitch 0x1000 = one sample per output sample,
//! pitch clamp 0x3fff, fixed-volume format, ENDX on every loop-end block)
//! are from public hardware documentation of the PS1 SPU, which the SPU2
//! voices extend (psx-spx, no code). Simplifications (D76): no Gaussian
//! interpolation (sample-and-hold), no ADSR (KON = full envelope, KOFF and a
//! non-repeating end = instant mute), no volume sweeps, no reverb, no core
//! master volumes, no noise or pitch modulation, no IRQ address.
//!
//! D122 adds what libsd drives: a loop address set by software (it wins
//! over the START flag until the next KON, UNVERIFIED), the ADSR registers
//! (stored only) and the cores' AutoDMA PCM input, mixed into the output
//! when the core's MMIX enables its dry input (bits 6/7).

/// Sound RAM size in bytes.
pub const RAM_BYTES: usize = 2 * 1024 * 1024;
/// Voices per core.
pub const VOICES: usize = 24;
/// Cores.
pub const CORES: usize = 2;
/// Samples in one 16-byte ADPCM block.
pub const BLOCK_SAMPLES: usize = 28;
/// Highest effective pitch (about 4× the base rate).
pub const MAX_PITCH: u16 = 0x3fff;

/// Loop flags in byte 1 of a block.
pub const FLAG_END: u8 = 1;
pub const FLAG_REPEAT: u8 = 2;
pub const FLAG_START: u8 = 4;

/// MMIX bits: the core's dry sound data input, left / right.
pub const MMIX_INPUT_L: u16 = 0x80;
pub const MMIX_INPUT_R: u16 = 0x40;

/// Prediction filter coefficients (positive, negative), in 1/64.
const FILTERS: [(i32, i32); 5] = [(0, 0), (60, 0), (115, -52), (98, -55), (122, -60)];

/// Decodes one 16-byte ADPCM block. `hist` = (previous sample, the one
/// before), updated in place across blocks.
pub fn decode_block(block: &[u8; 16], hist: &mut (i32, i32)) -> [i16; BLOCK_SAMPLES] {
    let mut shift = (block[0] & 0x0f) as u32;
    if shift > 12 {
        shift = 9;
    }
    let (f0, f1) = FILTERS[((block[0] >> 4) & 7).min(4) as usize];
    let mut out = [0i16; BLOCK_SAMPLES];
    for (i, o) in out.iter_mut().enumerate() {
        let nib = (block[2 + i / 2] >> (4 * (i % 2))) & 0x0f;
        // Sign-extended nibble in bits 12..15, then shifted right.
        let t = (((nib as u32) << 28) as i32 >> 16) >> shift;
        let s = (t + ((hist.0 * f0 + hist.1 * f1 + 32) >> 6)).clamp(-32768, 32767);
        hist.1 = hist.0;
        hist.0 = s;
        *o = s as i16;
    }
    out
}

/// Fixed-mode volume register → gain in 1/32768 (bits 0..14 = signed
/// volume / 2; bit 15 = sweep mode, not modelled: treated as full volume).
pub fn vol_gain(reg: u16) -> i32 {
    if reg & 0x8000 != 0 {
        return 0x7ffe;
    }
    ((((reg as u32) << 17) as i32) >> 16) as i16 as i32
}

/// One voice.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Voice {
    /// Start address (SSA), bytes.
    pub ssa: u32,
    /// Loop address (LSA), bytes.
    pub lsa: u32,
    /// Address of the block being played (NAX), bytes.
    pub nax: u32,
    pub pitch: u16,
    pub voll: u16,
    pub volr: u16,
    /// ADSR registers (stored; the envelope is not modelled).
    pub adsr1: u16,
    pub adsr2: u16,
    /// LSA was written by software since the last KON: it stays (the
    /// START flag does not replace it; KON keeps it once and clears this).
    pub lsa_fixed: bool,
    /// Playing (keyed on and not ended / keyed off).
    pub active: bool,
    counter: u32,
    idx: usize,
    flags: u8,
    hist: (i32, i32),
    buf: [i16; BLOCK_SAMPLES],
}

/// The SPU2: sound RAM, voices, ENDX per core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spu2 {
    /// Sound RAM (allocated on first write).
    ram: Vec<u8>,
    pub voices: Vec<Voice>,
    /// ENDX per core: bit v set = voice v reached an end block (or never
    /// played: all set at reset, UNVERIFIED — libsd/audsrv treat a set bit
    /// as "voice free").
    pub endx: [u32; CORES],
    /// AutoDMA PCM input per core (L, R at 48 kHz), consumed one frame per
    /// rendered frame (D122).
    pub input: [std::collections::VecDeque<(i16, i16)>; CORES],
    /// MMIX per core (bit 7 / 6 = dry input left / right).
    pub mmix: [u16; CORES],
}

impl Default for Spu2 {
    fn default() -> Self {
        Self {
            ram: Vec::new(),
            voices: vec![Voice::default(); CORES * VOICES],
            endx: [(1 << VOICES) - 1; CORES],
            input: Default::default(),
            mmix: [0; CORES],
        }
    }
}

fn vi(core: usize, v: usize) -> usize {
    (core % CORES) * VOICES + v % VOICES
}

impl Spu2 {
    /// Writes bytes into sound RAM at `addr` (wrapping at 2 MiB).
    pub fn write_ram(&mut self, addr: u32, data: &[u8]) {
        if self.ram.is_empty() {
            if data.is_empty() {
                return;
            }
            self.ram = vec![0; RAM_BYTES];
        }
        for (i, &b) in data.iter().take(RAM_BYTES).enumerate() {
            self.ram[(addr as usize + i) % RAM_BYTES] = b;
        }
    }

    /// Reads one sound RAM byte.
    pub fn ram_byte(&self, addr: u32) -> u8 {
        self.ram
            .get(addr as usize % RAM_BYTES)
            .copied()
            .unwrap_or(0)
    }

    fn block_at(&self, addr: u32) -> [u8; 16] {
        let a = addr & !15;
        std::array::from_fn(|i| self.ram_byte(a.wrapping_add(i as u32)))
    }

    pub fn voice(&self, core: usize, v: usize) -> &Voice {
        &self.voices[vi(core, v)]
    }

    pub fn voice_mut(&mut self, core: usize, v: usize) -> &mut Voice {
        &mut self.voices[vi(core, v)]
    }

    /// Sets SSA (byte address, 16-byte aligned).
    pub fn set_ssa(&mut self, core: usize, v: usize, addr: u32) {
        self.voice_mut(core, v).ssa = (addr & !15) % RAM_BYTES as u32;
    }

    /// Sets LSA from software (byte address, 16-byte aligned): START
    /// blocks no longer replace it; the next KON keeps it once (UNVERIFIED
    /// precedence, after psx-spx's description of the repeat address).
    pub fn set_lsa(&mut self, core: usize, v: usize, addr: u32) {
        let vo = self.voice_mut(core, v);
        vo.lsa = (addr & !15) % RAM_BYTES as u32;
        vo.lsa_fixed = true;
    }

    /// Moves NAX (byte address, 16-byte aligned); a playing voice goes on
    /// from the block there.
    pub fn set_nax(&mut self, core: usize, v: usize, addr: u32) {
        let i = vi(core, v);
        self.voices[i].nax = (addr & !15) % RAM_BYTES as u32;
        if self.voices[i].active {
            self.load_block(i);
        }
    }

    /// Envelope level as ENVX reads it: full while playing (no ADSR, D76).
    pub fn envx(&self, core: usize, v: usize) -> u16 {
        if self.voice(core, v).active {
            0x7fff
        } else {
            0
        }
    }

    pub fn set_pitch(&mut self, core: usize, v: usize, pitch: u16) {
        self.voice_mut(core, v).pitch = pitch;
    }

    pub fn set_vol(&mut self, core: usize, v: usize, l: u16, r: u16) {
        let vo = self.voice_mut(core, v);
        vo.voll = l;
        vo.volr = r;
    }

    /// Decodes the block at the voice's NAX into its buffer.
    fn load_block(&mut self, i: usize) {
        let nax = self.voices[i].nax;
        let b = self.block_at(nax);
        let vo = &mut self.voices[i];
        if b[1] & FLAG_START != 0 && !vo.lsa_fixed {
            vo.lsa = nax;
        }
        vo.flags = b[1];
        vo.buf = decode_block(&b, &mut vo.hist);
        vo.idx = 0;
    }

    /// KON for the voices in `mask` (bit v = voice v of `core`).
    pub fn key_on(&mut self, core: usize, mask: u32) {
        let core = core % CORES;
        for v in (0..VOICES).filter(|v| mask & (1 << v) != 0) {
            let i = vi(core, v);
            let vo = &mut self.voices[i];
            vo.nax = vo.ssa;
            // A loop address written before KON is kept (a START block
            // still replaces it); one written after KON wins over START.
            if !std::mem::take(&mut vo.lsa_fixed) {
                vo.lsa = vo.ssa;
            }
            vo.counter = 0;
            vo.hist = (0, 0);
            vo.active = true;
            self.endx[core] &= !(1 << v);
            self.load_block(i);
        }
    }

    /// KOFF for the voices in `mask`: instant mute (no release phase).
    pub fn key_off(&mut self, core: usize, mask: u32) {
        let core = core % CORES;
        for v in (0..VOICES).filter(|v| mask & (1 << v) != 0) {
            self.voices[vi(core, v)].active = false;
        }
    }

    /// Moves voice `i` past its current block, applying its loop flags.
    fn next_block(&mut self, i: usize) {
        let core = i / VOICES;
        let vo = &mut self.voices[i];
        if vo.flags & FLAG_END != 0 {
            self.endx[core] |= 1 << (i % VOICES);
            vo.nax = vo.lsa;
            if vo.flags & FLAG_REPEAT == 0 {
                // Release + envelope 0: silent from here on.
                vo.active = false;
                return;
            }
        } else {
            vo.nax = (vo.nax + 16) % RAM_BYTES as u32;
        }
        self.load_block(i);
    }

    /// Renders one 48 kHz output frame: the sum of all active voices and
    /// the cores' AutoDMA input (where MMIX lets it through), before
    /// clamping.
    pub fn render_frame(&mut self) -> (i32, i32) {
        let (mut l, mut r) = (0i32, 0i32);
        for c in 0..CORES {
            if let Some((il, ir)) = self.input[c].pop_front() {
                if self.mmix[c] & MMIX_INPUT_L != 0 {
                    l += il as i32;
                }
                if self.mmix[c] & MMIX_INPUT_R != 0 {
                    r += ir as i32;
                }
            }
        }
        for i in 0..self.voices.len() {
            if !self.voices[i].active {
                continue;
            }
            let vo = &mut self.voices[i];
            let s = vo.buf[vo.idx] as i32;
            l += (s * vol_gain(vo.voll)) >> 15;
            r += (s * vol_gain(vo.volr)) >> 15;
            vo.counter += vo.pitch.min(MAX_PITCH) as u32;
            while self.voices[i].active && self.voices[i].counter >= 0x1000 {
                let vo = &mut self.voices[i];
                vo.counter -= 0x1000;
                vo.idx += 1;
                if vo.idx == BLOCK_SAMPLES {
                    self.next_block(i);
                }
            }
        }
        (l, r)
    }

    /// Any voice playing.
    pub fn any_active(&self) -> bool {
        self.voices.iter().any(|v| v.active)
    }

    /// Anything to render: a voice playing or AutoDMA input waiting.
    pub fn busy(&self) -> bool {
        self.any_active() || self.input.iter().any(|q| !q.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(shift_filter: u8, flags: u8, nibbles: &[u8]) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[0] = shift_filter;
        b[1] = flags;
        for (i, &n) in nibbles.iter().enumerate() {
            b[2 + i / 2] |= (n & 15) << (4 * (i % 2));
        }
        b
    }

    #[test]
    fn decode_known_values() {
        let mut h = (0, 0);
        // Filter 0, shift 0: nibble 1 → 4096, 7 → 28672, 8 → -32768, F → -4096.
        let s = decode_block(&block(0x00, 0, &[1, 7, 8, 0xf]), &mut h);
        assert_eq!(&s[..5], &[4096, 28672, -32768, -4096, 0]);
        // Shift 12: the raw nibble; shift 13..15 act like 9.
        let mut h = (0, 0);
        assert_eq!(decode_block(&block(0x0c, 0, &[7]), &mut h)[0], 7);
        let mut h = (0, 0);
        assert_eq!(decode_block(&block(0x0d, 0, &[1]), &mut h)[0], 8);
        // Filter 1: (1000·60 + 32) >> 6 = 938, then (938·60 + 32) >> 6 = 879.
        let mut h = (1000, 0);
        let s = decode_block(&block(0x10, 0, &[]), &mut h);
        assert_eq!(&s[..2], &[938, 879]);
        // Filter 2 with negative history term: (100·115 − 50·52 + 32) >> 6
        // = (11500 − 2600 + 32) >> 6 = 139.
        let mut h = (100, 50);
        assert_eq!(decode_block(&block(0x20, 0, &[]), &mut h)[0], 139);
        // Filter 4: (64·122 − 0 + 32) >> 6 = 122; 3 and 4 differ.
        let mut h = (64, 0);
        assert_eq!(decode_block(&block(0x40, 0, &[]), &mut h)[0], 122);
        let mut h = (64, 64);
        assert_eq!(decode_block(&block(0x30, 0, &[]), &mut h)[0], 43);
        // Clamping: 7<<12 plus a large prediction saturates.
        let mut h = (32767, 0);
        assert_eq!(decode_block(&block(0x40, 0, &[7]), &mut h)[0], 32767);
    }

    #[test]
    fn volume_gain_format() {
        assert_eq!(vol_gain(0x3fff), 0x7ffe);
        assert_eq!(vol_gain(0x2000), 0x4000);
        assert_eq!(vol_gain(0), 0);
        // 0x4000..0x7fff are negative (phase inverted).
        assert_eq!(vol_gain(0x7fff), -2);
        assert_eq!(vol_gain(0x4000), -0x8000);
    }

    fn spu_with(blocks: &[[u8; 16]], at: u32) -> Spu2 {
        let mut s = Spu2::default();
        let bytes: Vec<u8> = blocks.iter().flatten().copied().collect();
        s.write_ram(at, &bytes);
        s.set_ssa(1, 3, at);
        s.set_vol(1, 3, 0x2000, 0x3fff);
        s
    }

    #[test]
    fn plays_at_pitch_and_ends() {
        // Two blocks of constant 4096, the second ends without repeat.
        let b = block(0x00, 0, &[1; 28]);
        let e = block(0x00, FLAG_END, &[1; 28]);
        let mut s = spu_with(&[b, e], 0x5010);
        s.set_pitch(1, 3, 0x1000);
        assert_eq!(s.endx[1] & 8, 8, "free at reset");
        s.key_on(1, 1 << 3);
        assert_eq!(s.endx[1] & 8, 0, "KON clears ENDX");
        // Left half volume: 4096 · 0x4000 >> 15 = 2048; right 4096·0x7ffe>>15 = 4095.
        for k in 0..56 {
            assert!(s.voice(1, 3).active, "frame {k}");
            assert_eq!(s.render_frame(), (2048, 4095));
        }
        assert!(!s.voice(1, 3).active);
        assert_eq!(s.endx[1] & 8, 8, "end block sets ENDX");
        assert_eq!(s.render_frame(), (0, 0));
    }

    #[test]
    fn half_pitch_takes_twice_as_long() {
        let e = block(0x00, FLAG_END, &[1; 28]);
        let mut s = spu_with(&[e], 0x100);
        s.set_pitch(1, 3, 0x800);
        s.key_on(1, 8);
        let n = (0..100).take_while(|_| s.render_frame() != (0, 0)).count();
        assert_eq!(n, 56);
        // Pitch above 0x3fff clamps: 28·0x1000 / 0x3fff = 7.0004 → 8 frames
        // (unclamped 0xffff would take 2).
        s.set_pitch(1, 3, 0xffff);
        s.key_on(1, 8);
        let n = (0..100).take_while(|_| s.render_frame() != (0, 0)).count();
        assert_eq!(n, 8);
    }

    #[test]
    fn repeat_loops_to_the_loop_start_block_and_sets_endx() {
        // Block 0 (1), block 1 = loop start (2), block 2 = end+repeat (3).
        let b0 = block(0x00, 0, &[1; 28]);
        let b1 = block(0x00, FLAG_START, &[2; 28]);
        let b2 = block(0x00, FLAG_END | FLAG_REPEAT, &[3; 28]);
        let mut s = spu_with(&[b0, b1, b2], 0x1000);
        s.set_vol(1, 3, 0x3fff, 0x3fff);
        s.set_pitch(1, 3, 0x1000);
        s.key_on(1, 8);
        let g = |x: i32| (x * 0x7ffe) >> 15;
        let want: Vec<i32> = [1, 2, 3, 2, 3]
            .iter()
            .flat_map(|&n| std::iter::repeat_n(g(n << 12), 28))
            .collect();
        let got: Vec<i32> = (0..28 * 5).map(|_| s.render_frame().0).collect();
        assert_eq!(got, want);
        assert!(s.voice(1, 3).active, "repeat keeps playing");
        assert_eq!(s.endx[1] & 8, 8, "loop end sets ENDX even when repeating");
        assert_eq!(s.voice(1, 3).lsa, 0x1010);
    }

    #[test]
    fn key_off_mutes_and_voices_mix() {
        let e = block(0x00, FLAG_REPEAT | FLAG_END, &[1; 28]);
        let mut s = spu_with(&[e], 0x200);
        s.set_ssa(0, 0, 0x200);
        s.set_vol(0, 0, 0x3fff, 0);
        s.set_pitch(0, 0, 0x1000);
        s.set_pitch(1, 3, 0x1000);
        s.key_on(1, 8);
        s.key_on(0, 1);
        assert_eq!(s.render_frame(), (2048 + 4095, 4095));
        s.key_off(1, 8);
        assert_eq!(s.render_frame(), (4095, 0));
        assert!(!s.voice(1, 3).active);
        s.key_off(0, 1);
        assert!(!s.any_active());
    }

    #[test]
    fn history_carries_across_blocks() {
        // Block 0 ends at 4096 (nibble 1, filter 0); block 1 filter 1 with
        // zero nibbles predicts (4096·60+32)>>6 = 3840.
        let b0 = block(0x00, 0, &[1; 28]);
        let b1 = block(0x10, FLAG_END, &[]);
        let mut s = spu_with(&[b0, b1], 0x40);
        s.set_vol(1, 3, 0x2000, 0x2000);
        s.set_pitch(1, 3, 0x1000);
        s.key_on(1, 8);
        for _ in 0..28 {
            s.render_frame();
        }
        assert_eq!(s.render_frame().0, 3840 / 2);
    }

    #[test]
    fn software_loop_address_and_start_flag_precedence() {
        // b0, b1 = START, b2 = END+REPEAT, b3 (only reached via LSA).
        let b0 = block(0x00, 0, &[1; 28]);
        let b1 = block(0x00, FLAG_START, &[2; 28]);
        let b2 = block(0x00, FLAG_END | FLAG_REPEAT, &[3; 28]);
        let mut s = spu_with(&[b0, b1, b2], 0x1000);
        s.set_pitch(1, 3, 0x1000);
        // LSA written before KON: kept, but the START block replaces it.
        s.set_lsa(1, 3, 0x1000);
        s.key_on(1, 8);
        assert_eq!(s.voice(1, 3).lsa, 0x1000);
        for _ in 0..28 * 2 {
            s.render_frame();
        }
        assert_eq!(s.voice(1, 3).lsa, 0x1010, "START replaced it");
        // Written after KON: wins over START.
        s.key_on(1, 8);
        s.set_lsa(1, 3, 0x1020);
        for _ in 0..28 * 3 {
            s.render_frame();
        }
        assert_eq!(s.voice(1, 3).nax, 0x1020, "looped to the software LSA");
        // KON without a write starts over with LSA = SSA.
        s.key_on(1, 8);
        s.key_on(1, 8);
        assert_eq!(s.voice(1, 3).lsa, 0x1000);
        assert!(!s.voice(1, 3).lsa_fixed);
    }

    #[test]
    fn core_input_mixes_through_mmix() {
        let mut s = Spu2::default();
        assert!(!s.busy());
        s.input[0].extend([(100, -200), (300, 400)]);
        s.input[1].push_back((5, 6));
        s.mmix = [MMIX_INPUT_L | MMIX_INPUT_R, MMIX_INPUT_R];
        assert!(s.busy() && !s.any_active());
        assert_eq!(s.render_frame(), (100, -200 + 6));
        s.mmix[0] = MMIX_INPUT_L;
        assert_eq!(s.render_frame(), (300, 0));
        assert!(!s.busy());
        assert_eq!(s.render_frame(), (0, 0));
    }
}
