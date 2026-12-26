// SPDX-License-Identifier: GPL-3.0-or-later
//! GS (graphics synthesizer) software renderer, step 1 (DECISIONS D39).
//!
//! Simple, slow and meant to be *accurate first*: it is the reference the
//! later Vulkan layer is tested against (NEXT step 2). It consumes GIF data
//! (PATH3 qwords from the DMA controller), keeps the 4 MiB GS local memory,
//! and draws into it. [`Gs::snapshot`] reads the displayed frame.
//!
//! Step 1 covers: GIFtag PACKED / REGLIST / IMAGE, the general registers
//! needed for flat and Gouraud-shaded points, lines, triangles (list, strip,
//! fan) and sprites, scissor, frame-buffer mask, host→local image transfers,
//! for PSMCT32 and PSMCT24. Step 2 (D45): textures in PSMCT32/24 (nearest,
//! UV or perspective-correct STQ, REPEAT/CLAMP/REGION modes, all TFX modes,
//! TEXA alpha) and alpha blending. Step 3 (D46): depth test + Z write
//! (PSMZ32/24), alpha test. Step 4 (D47): all GS memory layouts
//! (16-bit colour + Z, 8/4-bit indexed incl. T8H/T4HL/T4HH), CLUT loads
//! (CSM1, CLD 0-5, TEX2) and indexed / 16-bit textures. Not yet: bilinear
//! filtering, mipmaps, CSM2 CLUTs (counted in [`Gs::unsupported`]).
//!
//! Register numbers, bit fields and the PSMCT32 memory layout are from public
//! PS2 GS documentation as remembered — UNVERIFIED until checked against a
//! hardware capture or a second implementation (LESSONS).

pub mod front;
pub mod gif;
pub mod mem;
pub mod pipe;
pub mod png;
mod raster;
pub mod xfer;

pub use mem::{PSMCT16, PSMCT16S, PSMCT24, PSMCT32, PSMT4, PSMT8, VRAM_WORDS};
pub use raster::par::BandStats;

/// General GS register numbers (A+D addresses).
pub mod reg {
    pub const PRIM: u8 = 0x00;
    pub const RGBAQ: u8 = 0x01;
    pub const ST: u8 = 0x02;
    pub const UV: u8 = 0x03;
    pub const XYZF2: u8 = 0x04;
    pub const XYZ2: u8 = 0x05;
    pub const TEX0_1: u8 = 0x06;
    pub const TEX0_2: u8 = 0x07;
    pub const CLAMP_1: u8 = 0x08;
    pub const CLAMP_2: u8 = 0x09;
    pub const XYZF3: u8 = 0x0C;
    pub const XYZ3: u8 = 0x0D;
    pub const XYOFFSET_1: u8 = 0x18;
    pub const XYOFFSET_2: u8 = 0x19;
    pub const TEX1_1: u8 = 0x14;
    pub const TEX2_1: u8 = 0x16;
    pub const TEX2_2: u8 = 0x17;
    pub const PRMODECONT: u8 = 0x1A;
    pub const PRMODE: u8 = 0x1B;
    pub const SCISSOR_1: u8 = 0x40;
    pub const TEXA: u8 = 0x3B;
    pub const SCISSOR_2: u8 = 0x41;
    pub const ALPHA_1: u8 = 0x42;
    pub const ALPHA_2: u8 = 0x43;
    pub const TEST_1: u8 = 0x47;
    pub const TEST_2: u8 = 0x48;
    pub const FRAME_1: u8 = 0x4C;
    pub const FRAME_2: u8 = 0x4D;
    pub const ZBUF_1: u8 = 0x4E;
    pub const ZBUF_2: u8 = 0x4F;
    pub const BITBLTBUF: u8 = 0x50;
    pub const TRXPOS: u8 = 0x51;
    pub const TRXREG: u8 = 0x52;
    pub const TRXDIR: u8 = 0x53;
    pub const SIGNAL: u8 = 0x60;
    pub const FINISH: u8 = 0x61;
    pub const LABEL: u8 = 0x62;
}

/// Event bits reported to the GS CSR (privileged register, D48).
pub const EVENT_SIGNAL: u64 = 1 << 0;
pub const EVENT_FINISH: u64 = 1 << 1;

/// One vertex as kicked by XYZ2/XYZF2 (coordinates in 12.4 fixed point,
/// window-relative, i.e. after XYOFFSET).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Vertex {
    pub x: i32,
    pub y: i32,
    pub rgba: [u8; 4],
    /// UV register: texel coordinates in 10.4 fixed point (FST = 1).
    pub u: i32,
    pub v: i32,
    /// ST register and Q (from RGBAQ) as f32 bit patterns (FST = 0).
    pub stq: [u32; 3],
    /// Depth: 32 bits (XYZ2/3) or 24 bits (XYZF2/3).
    pub z: u32,
}

/// One primitive as kicked, with the registers in effect (D70): input of
/// the Vulkan rasterizer, recorded only when [`Gs::record`] is `Some`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrawCall {
    /// PRIM type: 0 point, 1/2 line, 3/4/5 triangle, 6 sprite.
    pub prim: u8,
    /// Attributes in effect (PRIM or PRMODE): IIP, TME, FGE, ABE, AA1,
    /// FST, CTXT, FIX bits.
    pub attrs: u64,
    /// Vertices in kick order (triangle fans: the fan centre first); only
    /// the first 1 (point) or 2 (line, sprite) are used.
    pub verts: [Vertex; 3],
    /// Context registers of `attrs.CTXT`.
    pub frame: u64,
    pub scissor: u64,
    pub tex0: u64,
    pub tex1: u64,
    pub clamp: u64,
    pub alpha: u64,
    pub test: u64,
    pub zbuf: u64,
    pub texa: u64,
}

/// One recorded GS operation that changes local memory or the CLUT (D72):
/// replaying the ops in order over the VRAM and CLUT at recording start
/// reproduces the renderer's result (draws on any rasterizer, the others
/// through [`xfer`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GsOp {
    /// A kicked primitive.
    Draw(DrawCall),
    /// Host→local pixels `first..first + px.len()` of the transfer set up by
    /// BITBLTBUF/TRXPOS/TRXREG ([`xfer::image_pixels`]).
    Image {
        blt: u64,
        pos: u64,
        rr: u64,
        first: u64,
        px: Vec<u32>,
    },
    /// Local→local copy ([`xfer::local_copy`]).
    Copy { blt: u64, pos: u64, rr: u64 },
    /// A CLUT load that happened (CSM1; [`xfer::load_clut`]).
    Clut { tex0: u64 },
}

/// Counters of features the renderer met but does not implement yet.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Unsupported {
    /// Textured primitives drawn without (or with an unsupported) texture.
    pub textured_prims: u64,
    /// Alpha-blended primitives drawn unblended (always 0 since D45; kept
    /// for the report format).
    pub alpha_blended_prims: u64,
    /// Depth-tested primitives drawn without the test (unsupported Z format).
    pub depth_tested_prims: u64,
    /// Pixel formats met that have no memory layout (unknown PSM values).
    pub pixel_formats: Vec<u8>,
    /// CLUT loads in CSM2 layout (not loaded; CSM1 only, D47).
    pub clut_csm2: u64,
    /// Local→host transfers (TRXDIR 1), not implemented: the EE reads nothing.
    pub local_to_host: u64,
    /// Local→local copies between formats of different pixel size (copied
    /// as raw values anyway; real hardware reinterprets memory, D48).
    pub mixed_size_copies: u64,
    /// Primitives that ask for mipmaps (TEX1.MXL > 0 with a mipmap MMIN);
    /// drawn from level 0 only (D48).
    pub mipmapped_prims: u64,
}

/// An RGBA8 image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Wall-clock time spent in the renderer, kept only while
/// [`Gs::timing`] is `Some` (`run --profile`, D77). Primitive rasterization
/// and image transfers / CLUT loads / local copies are timed disjointly.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GsTiming {
    pub draw: std::time::Duration,
    pub draws: u64,
    pub xfer: std::time::Duration,
    pub xfers: u64,
    /// External replays of the record (the Vulkan renderer's per-chunk
    /// flush, D82), timed by their caller (D110).
    pub replay: std::time::Duration,
    pub replays: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gs {
    /// GS local memory, 4 MiB as 32-bit words.
    pub vram: Vec<u32>,
    /// General registers by address (64-bit values).
    pub regs: [u64; 0x80],
    /// Vertex queue of the current primitive.
    queue: Vec<Vertex>,
    /// Current colour (RGBAQ) and state of the GIF parser.
    pub(crate) gif: gif::GifState,
    /// Host→local transfer cursor (pixels written so far).
    trx_pixels: u64,
    /// Partial PSMCT24 bytes between qwords.
    trx_bytes: Vec<u8>,
    pub unsupported: Unsupported,
    /// Primitives drawn (for reports).
    pub prims_drawn: u64,
    /// CLUT buffer: 512 raw entries (32-bit colours or 16-bit values), D47.
    pub clut: Vec<u32>,
    /// CBP0 / CBP1 for the conditional CLUT loads (CLD 4/5).
    cbp: [u32; 2],
    /// SIGLBLID (privileged): SIGID in bits 0..32, LBLID in bits 32..64.
    pub siglblid: u64,
    /// SIGNAL/FINISH events not yet taken by the CSR ([`EVENT_SIGNAL`],
    /// [`EVENT_FINISH`]); see [`Gs::take_events`].
    pub events: u64,
    /// Everything that changes VRAM or the CLUT, in order, recorded when
    /// `Some` (D70, D72; capped at [`MAX_RECORD`] ops, the rest is dropped).
    pub record: Option<Vec<GsOp>>,
    /// Draw / transfer timing, `None` = off (one branch per kick or transfer).
    pub timing: Option<GsTiming>,
    /// Internal resolution scaling (D79): shadow renderers, `None` at 1×.
    upscale: Option<Box<Upscale>>,
    /// Sub-pixel shift of a shadow renderer (12.4 units subtracted from
    /// every kicked vertex); (0, 0) for the real GS.
    sub: (i32, i32),
    /// Forced bilinear texture sampling (D81), shadows included.
    force_bilinear: bool,
    /// Hardware replay mode (D82): kicked primitives are only recorded, not
    /// rasterized; an external renderer replays [`Gs::record`] and writes the
    /// result back into `vram`/`clut`. See [`Gs::set_hw_replay`].
    hw_replay: bool,
    /// Ops dropped because the record was full while in hardware replay
    /// mode (their pixels are missing from the frame).
    pub hw_dropped: u64,
    /// Use the frozen pre-speed-up transfer code (test oracle, see
    /// [`Gs::set_reference`]).
    reference: bool,
    /// Band-parallel drawing (D120): settings and the pending segment.
    bands: raster::par::Bands,
}

/// Internal resolution factors [`Gs::set_scale`] accepts (D79).
pub const SCALES: [u32; 3] = [1, 2, 4];

/// The N² − 1 shadow renderers of an N× internal resolution (D79).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Upscale {
    n: u32,
    /// Shadow k + 1 in row-major sub-sample order (sx = (k+1) % n, sy = (k+1) / n).
    shadows: Vec<Gs>,
}

/// Most ops kept by [`Gs::record`].
pub const MAX_RECORD: usize = 1 << 20;

impl Default for Gs {
    fn default() -> Self {
        let mut regs = [0u64; 0x80];
        regs[reg::PRMODECONT as usize] = 1;
        regs[reg::TRXDIR as usize] = 3;
        Gs {
            vram: vec![0; VRAM_WORDS],
            regs,
            queue: Vec::new(),
            gif: gif::GifState::default(),
            trx_pixels: 0,
            trx_bytes: Vec::new(),
            unsupported: Unsupported::default(),
            prims_drawn: 0,
            clut: vec![0; 512],
            cbp: [0; 2],
            siglblid: 0,
            events: 0,
            record: None,
            timing: None,
            upscale: None,
            sub: (0, 0),
            force_bilinear: false,
            hw_replay: false,
            hw_dropped: 0,
            reference: false,
            bands: raster::par::Bands::new(raster::par::default_threads()),
        }
    }
}

fn bits(v: u64, lo: u32, n: u32) -> u64 {
    (v >> lo) & ((1u64 << n) - 1)
}

impl Gs {
    /// Attributes in effect (PRIM or PRMODE, chosen by PRMODECONT.AC).
    fn attrs(&self) -> u64 {
        if self.regs[reg::PRMODECONT as usize] & 1 != 0 {
            self.regs[reg::PRIM as usize]
        } else {
            self.regs[reg::PRMODE as usize]
        }
    }

    /// Appends `op` to [`Gs::record`] (when recording and below the cap).
    fn push_op(&mut self, op: GsOp) {
        if let Some(rec) = self.record.as_mut() {
            if rec.len() < MAX_RECORD {
                rec.push(op);
            } else if self.hw_replay {
                self.hw_dropped += 1;
            }
        }
    }

    /// Hardware replay mode (D82). On: every kicked primitive is recorded
    /// (recording starts if it was off) but not rasterized; transfers and
    /// CLUT loads still update `vram`/`clut` as usual. The owner of the
    /// replay must, after each run chunk, take [`Gs::record`], replay it on
    /// top of the VRAM/CLUT the chunk started from and write the result back
    /// (`gpu-vk::hwgs::HwGs`). Not available with internal resolution
    /// scaling (the shadows would still rasterize in software). Off: back to
    /// the software rasterizer, recording stops.
    pub fn set_hw_replay(&mut self, on: bool) -> Result<(), String> {
        if on && self.scale() != 1 {
            return Err("the Vulkan renderer does not support internal resolution > 1 yet".into());
        }
        self.hw_replay = on;
        self.record = on.then(Vec::new);
        Ok(())
    }

    /// Test oracle switch: `true` makes [`Gs::image_qword`] use the frozen
    /// [`xfer::image_pixels_reference`] (the bulk [`Gs::gif_qwords`] path is
    /// then not taken by callers that honour it). Shadows follow.
    #[doc(hidden)]
    pub fn set_reference(&mut self, on: bool) {
        self.reference = on;
        if let Some(u) = self.upscale.as_mut() {
            for s in &mut u.shadows {
                s.set_reference(on);
            }
        }
    }

    /// Whether the frozen reference transfer code is selected.
    #[doc(hidden)]
    pub fn reference(&self) -> bool {
        self.reference
    }

    /// Whether hardware replay mode is on (D82).
    pub fn hw_replay(&self) -> bool {
        self.hw_replay
    }

    pub(crate) fn note_format(&mut self, psm: u8) {
        if !self.unsupported.pixel_formats.contains(&psm)
            && self.unsupported.pixel_formats.len() < 16
        {
            self.unsupported.pixel_formats.push(psm);
        }
    }

    /// Internal resolution factor (1 = native).
    pub fn scale(&self) -> u32 {
        self.upscale.as_ref().map_or(1, |u| u.n)
    }

    /// Sets the internal resolution factor (one of [`SCALES`], D79). The
    /// guest-visible GS is unchanged; for `n` > 1 the shadow renderers start
    /// as copies of the current state (vertices already queued are shifted
    /// too), so content drawn before stays native-looking until redrawn.
    pub fn set_scale(&mut self, n: u32) -> Result<(), String> {
        if !SCALES.contains(&n) {
            return Err(format!("scale {n} not supported (use 1, 2 or 4)"));
        }
        if n == self.scale() {
            return Ok(());
        }
        if self.hw_replay {
            return Err(format!(
                "scale {n}: the Vulkan renderer does not support internal resolution > 1 yet"
            ));
        }
        self.upscale = None;
        if n == 1 {
            return Ok(());
        }
        let step = 16 / n as i32;
        let shadows = (1..n * n)
            .map(|k| {
                let mut s = self.clone();
                s.record = None;
                s.timing = None;
                s.sub = ((k % n) as i32 * step, (k / n) as i32 * step);
                for v in &mut s.queue {
                    v.x -= s.sub.0;
                    v.y -= s.sub.1;
                }
                s
            })
            .collect();
        self.upscale = Some(Box::new(Upscale { n, shadows }));
        Ok(())
    }

    /// Workers that draw a batch of primitives together (D120; 1 = the
    /// serial renderer). The result is bit-identical for any count.
    pub fn draw_threads(&self) -> u32 {
        self.bands.threads
    }

    /// Sets [`Gs::draw_threads`] (clamped to 1..=16); shadows follow. The
    /// default comes from `PCPORT_GS_THREADS`.
    pub fn set_draw_threads(&mut self, n: u32) {
        self.bands.threads = n.clamp(1, 16);
        if let Some(u) = self.upscale.as_mut() {
            for s in &mut u.shadows {
                s.set_draw_threads(n);
            }
        }
    }

    /// Test/tuning knob (D120): the least estimated pixels of a segment for
    /// drawing it with several workers (0 = always when threads > 1).
    #[doc(hidden)]
    pub fn set_draw_min_work(&mut self, px: u64) {
        self.bands.min_work = px;
        if let Some(u) = self.upscale.as_mut() {
            for s in &mut u.shadows {
                s.set_draw_min_work(px);
            }
        }
    }

    /// Test knob (D120): draw the band parts of a segment one after another
    /// in reverse order instead of in parallel (must not change anything).
    #[doc(hidden)]
    pub fn set_draw_reversed(&mut self, on: bool) {
        self.bands.reversed = on;
        if let Some(u) = self.upscale.as_mut() {
            for s in &mut u.shadows {
                s.set_draw_reversed(on);
            }
        }
    }

    /// Band renderer counters since this `Gs` was made (D120).
    pub fn band_stats(&self) -> BandStats {
        self.bands.stats
    }

    /// Starts collecting kicked primitives into band segments (D120) when
    /// more than one draw thread is set; [`Gs::end_deferred`] draws them.
    pub(crate) fn begin_deferred(&mut self) {
        self.bands.defer = self.bands.threads > 1;
    }

    /// Draws everything collected since [`Gs::begin_deferred`].
    pub(crate) fn end_deferred(&mut self) {
        self.flush_draws();
        self.bands.defer = false;
    }

    /// Draws the pending band segment (before anything reads or writes VRAM
    /// or the CLUT outside the rasterizer). Timed as drawing.
    pub(crate) fn flush_draws(&mut self) {
        if !self.bands.pending() {
            return;
        }
        let t = self.tick();
        self.bands.flush(&mut self.vram);
        if let (Some(t), Some(g)) = (t, self.timing.as_mut()) {
            g.draw += t.elapsed();
        }
    }

    /// Whether every textured sample is forced to bilinear (D81).
    pub fn texture_filter(&self) -> bool {
        self.force_bilinear
    }

    /// Forces bilinear sampling for every textured sample regardless of
    /// TEX1 (D81); the D79 shadow renderers follow (shadows made later by
    /// [`Gs::set_scale`] clone this flag). Changes VRAM contents like scaling.
    pub fn set_texture_filter(&mut self, bilinear: bool) {
        self.force_bilinear = bilinear;
        if let Some(u) = self.upscale.as_mut() {
            for s in &mut u.shadows {
                s.force_bilinear = bilinear;
            }
        }
    }

    /// Writes a general register (as through A+D).
    pub fn write_reg(&mut self, addr: u8, v: u64) {
        if let Some(u) = self.upscale.as_mut() {
            for s in &mut u.shadows {
                s.write_reg(addr, v);
            }
        }
        let a = (addr & 0x7F) as usize;
        self.regs[a] = v;
        match addr {
            reg::PRIM => self.queue.clear(),
            reg::XYZ2 => self.vertex(v, true, false),
            reg::XYZF2 => self.vertex(v, true, true),
            reg::XYZ3 => self.vertex(v, false, false),
            reg::XYZF3 => self.vertex(v, false, true),
            reg::TEX0_1 | reg::TEX0_2 => {
                if self.clut_due(v) {
                    self.clut_load(v);
                }
            }
            reg::TEX2_1 | reg::TEX2_2 => {
                // TEX2 replaces PSM and the CLUT fields of TEX0 (D47).
                let t0 = (reg::TEX0_1 + (addr - reg::TEX2_1)) as usize;
                let m = 0x3F << 20 | 0x7FF_FFFF << 37;
                self.regs[t0] = (self.regs[t0] & !m) | (v & m);
                if self.clut_due(self.regs[t0]) {
                    self.clut_load(self.regs[t0]);
                }
            }
            // SIGNAL / LABEL: ID bits selected by the mask (upper word)
            // replace SIGID / LBLID. FINISH: drawing is immediate here, so
            // the event fires at once (D48).
            reg::SIGNAL | reg::LABEL => {
                let sh = if addr == reg::SIGNAL { 0 } else { 32 };
                let m = (v >> 32) << sh;
                self.siglblid = (self.siglblid & !m) | ((v & 0xFFFF_FFFF) << sh & m);
                if addr == reg::SIGNAL {
                    self.events |= EVENT_SIGNAL;
                }
            }
            reg::FINISH => self.events |= EVENT_FINISH,
            reg::TRXDIR => {
                self.trx_pixels = 0;
                self.trx_bytes.clear();
                match bits(v, 0, 2) {
                    1 => self.unsupported.local_to_host += 1,
                    2 => {
                        self.flush_draws();
                        let t = self.tick();
                        self.local_copy();
                        self.tock(t, false);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Takes the pending SIGNAL/FINISH event bits.
    pub fn take_events(&mut self) -> u64 {
        std::mem::take(&mut self.events)
    }

    /// Start of a timed section (`None` while timing is off).
    pub(crate) fn tick(&self) -> Option<std::time::Instant> {
        self.timing.map(|_| std::time::Instant::now())
    }

    /// End of a timed section started by [`Gs::tick`]: `draw` picks the bucket.
    pub(crate) fn tock(&mut self, t: Option<std::time::Instant>, draw: bool) {
        if let (Some(t), Some(g)) = (t, self.timing.as_mut()) {
            let d = t.elapsed();
            if draw {
                g.draw += d;
                g.draws += 1;
            } else {
                g.xfer += d;
                g.xfers += 1;
            }
        }
    }

    /// Takes the timing accumulated since the last call (zeroes it).
    pub fn take_timing(&mut self) -> Option<GsTiming> {
        self.timing.as_mut().map(std::mem::take)
    }

    fn vertex(&mut self, v: u64, kick: bool, fog: bool) {
        let ctxt = bits(self.attrs(), 9, 1) as usize;
        let off = self.regs[reg::XYOFFSET_1 as usize + ctxt];
        let x = bits(v, 0, 16) as i32 - bits(off, 0, 16) as i32 - self.sub.0;
        let y = bits(v, 16, 16) as i32 - bits(off, 32, 16) as i32 - self.sub.1;
        let c = self.regs[reg::RGBAQ as usize];
        let rgba = [0, 8, 16, 24].map(|s| (c >> s) as u8);
        let uv = self.regs[reg::UV as usize];
        let st = self.regs[reg::ST as usize];
        self.queue.push(Vertex {
            x,
            y,
            rgba,
            u: bits(uv, 0, 14) as i32,
            v: bits(uv, 16, 14) as i32,
            stq: [st as u32, (st >> 32) as u32, (c >> 32) as u32],
            z: if fog {
                bits(v, 32, 24) as u32
            } else {
                (v >> 32) as u32
            },
        });
        let prim = bits(self.regs[reg::PRIM as usize], 0, 3);
        let need = match prim {
            0 => 1,
            1 | 2 | 6 => 2,
            _ => 3,
        };
        if self.queue.len() < need {
            return;
        }
        if kick {
            let attrs = self.attrs();
            // Textures on points/lines are not sampled yet (D45).
            if bits(attrs, 4, 1) == 1 && matches!(prim, 0..=2) {
                self.unsupported.textured_prims += 1;
            }
            let n = self.queue.len();
            let vs: Vec<Vertex> = self.queue[n - need..].to_vec();
            let gouraud = bits(attrs, 3, 1) == 1;
            if self.record.is_some() {
                let mut verts = [Vertex::default(); 3];
                let src = if prim == 5 {
                    [self.queue[0], vs[1], vs[2]].to_vec()
                } else {
                    vs.clone()
                };
                verts[..src.len()].copy_from_slice(&src);
                let r = |a: u8| self.regs[a as usize + ctxt];
                let call = DrawCall {
                    prim: prim as u8,
                    attrs,
                    verts,
                    frame: r(reg::FRAME_1),
                    scissor: r(reg::SCISSOR_1),
                    tex0: r(reg::TEX0_1),
                    tex1: r(reg::TEX1_1),
                    clamp: r(reg::CLAMP_1),
                    alpha: r(reg::ALPHA_1),
                    test: r(reg::TEST_1),
                    zbuf: r(reg::ZBUF_1),
                    texa: self.regs[reg::TEXA as usize],
                };
                self.push_op(GsOp::Draw(call));
            }
            if self.hw_replay {
                self.prims_drawn += 1;
                self.keep_queue(prim, need);
                return;
            }
            let t = self.tick();
            let shape = match prim {
                0 => Some(raster::Shape::Point(vs[0])),
                1 | 2 => Some(raster::Shape::Line(vs[0], vs[1], gouraud)),
                6 => Some(raster::Shape::Sprite(vs[0], vs[1])),
                5 => Some(raster::Shape::Triangle(
                    [self.queue[0], vs[1], vs[2]],
                    gouraud,
                )),
                3 | 4 => Some(raster::Shape::Triangle([vs[0], vs[1], vs[2]], gouraud)),
                _ => None, // 7: reserved
            };
            if let Some(shape) = shape {
                let job = raster::setup(self, ctxt, shape);
                if self.bands.defer {
                    self.bands.push(job, &mut self.vram, &self.clut);
                } else {
                    raster::draw(
                        raster::Mem::new(&mut self.vram, &self.clut),
                        &job,
                        raster::Rows::ALL,
                    );
                }
            }
            self.tock(t, true);
            self.prims_drawn += 1;
        }
        self.keep_queue(prim, need);
    }

    /// Drops the queued vertices the next kick does not need.
    fn keep_queue(&mut self, prim: u64, need: usize) {
        match prim {
            0 | 1 | 3 | 6 => self.queue.clear(),
            5 => {
                // fan: keep the first vertex and the last one
                let first = self.queue[0];
                let last = *self.queue.last().unwrap();
                self.queue = vec![first, last];
            }
            _ => {
                let n = self.queue.len();
                self.queue.drain(..n + 1 - need);
            }
        }
    }

    /// CLUT load triggered by a TEX0/TEX2 write (CLD: 0 none, 1 load, 2/3
    /// load and set CBP0/CBP1, 4/5 load if CBP differs from CBP0/CBP1).
    /// CSM1 layout: PSMT4 → 8×2 entries; PSMT8 → 16×16 entries with index
    /// bits 3 and 4 swapped. PSMT4 entries go to CSA × 16 (UNVERIFIED, D47).
    fn clut_load(&mut self, t0: u64) {
        if bits(t0, 55, 1) == 1 {
            self.unsupported.clut_csm2 += 1;
            return;
        }
        // Pending band primitives keep their own CLUT snapshots; only a
        // load from a page they write must wait for them (D120).
        if self.bands.clut_load_waits(bits(t0, 37, 14) as u32) {
            self.flush_draws();
        }
        let t = self.tick();
        if let Some(other) = xfer::load_clut(&self.vram, &mut self.clut, t0) {
            self.note_format(other);
        }
        self.bands.clut_changed();
        self.push_op(GsOp::Clut { tex0: t0 });
        self.tock(t, false);
    }

    /// The CLD decision of a TEX0/TEX2 write: whether [`Gs::clut_load`]
    /// must run (updates CBP0/CBP1 like the hardware).
    fn clut_due(&mut self, t0: u64) -> bool {
        let psm = bits(t0, 20, 6) as u8;
        if !mem::indexed(psm) {
            return false;
        }
        let cbp = bits(t0, 37, 14) as u32;
        match bits(t0, 61, 3) {
            1 => true,
            2 => {
                self.cbp[0] = cbp;
                true
            }
            3 => {
                self.cbp[1] = cbp;
                true
            }
            c @ (4 | 5) => {
                let i = (c - 4) as usize;
                let changed = self.cbp[i] != cbp;
                self.cbp[i] = cbp;
                changed
            }
            _ => false,
        }
    }

    /// Local→local transfer (TRXDIR 2, D48): copies the TRXREG rectangle
    /// from (SSAX, SSAY) in the source buffer (BITBLTBUF SBP/SBW/SPSM) to
    /// (DSAX, DSAY) in the destination buffer, pixel by pixel in the order
    /// TRXPOS.DIR gives (0: top-left first, 1: bottom-left, 2: top-right,
    /// 3: bottom-right), so overlapping copies behave as the order implies.
    /// Coordinates wrap at 2048. Raw values are copied; the destination
    /// keeps bits outside its field (e.g. the alpha byte of PSMCT24).
    fn local_copy(&mut self) {
        let blt = self.regs[reg::BITBLTBUF as usize];
        let pos = self.regs[reg::TRXPOS as usize];
        let rr = self.regs[reg::TRXREG as usize];
        match xfer::local_copy(&mut self.vram, blt, pos, rr) {
            xfer::CopyResult::Copied { mixed_size } => {
                if mixed_size {
                    self.unsupported.mixed_size_copies += 1;
                }
            }
            xfer::CopyResult::UnknownFormats(fs) => {
                for p in fs.into_iter().flatten() {
                    self.note_format(p);
                }
            }
        }
        self.push_op(GsOp::Copy { blt, pos, rr });
    }

    /// Host→local image data (GIF IMAGE mode), one qword. Pixels are packed
    /// little-endian at the format's size (24-bit formats: 3 bytes; 4-bit:
    /// low nibble first).
    pub fn image_qword(&mut self, q: &[u8; 16]) {
        self.flush_draws();
        if let Some(u) = self.upscale.as_mut() {
            for s in &mut u.shadows {
                s.image_qword(q);
            }
        }
        if bits(self.regs[reg::TRXDIR as usize], 0, 2) != 0 {
            return;
        }
        let blt = self.regs[reg::BITBLTBUF as usize];
        let pos = self.regs[reg::TRXPOS as usize];
        let rr = self.regs[reg::TRXREG as usize];
        let dpsm = bits(blt, 56, 6) as u8;
        let Some(bpp) = mem::bpp(dpsm) else {
            self.note_format(dpsm);
            return;
        };
        self.trx_bytes.extend_from_slice(q);
        let step = (bpp as usize / 8).max(1);
        let full = self.trx_bytes.len() / step * step;
        let mut px = Vec::with_capacity(32);
        for c in self.trx_bytes[..full].chunks_exact(step) {
            match bpp {
                4 => px.extend([c[0] as u32 & 0xF, c[0] as u32 >> 4]),
                _ => px.push(c.iter().rev().fold(0, |a, &b| a << 8 | b as u32)),
            }
        }
        self.trx_bytes.drain(..full);
        let first = self.trx_pixels;
        self.trx_pixels = if self.reference {
            xfer::image_pixels_reference(&mut self.vram, blt, pos, rr, first, &px)
        } else {
            xfer::image_pixels(&mut self.vram, blt, pos, rr, first, &px)
        };
        if self.record.is_some() && !px.is_empty() {
            // Extend the previous op when it is the same transfer.
            if let Some(GsOp::Image {
                blt: b,
                pos: p,
                rr: r,
                first: f,
                px: v,
            }) = self.record.as_mut().and_then(|r| r.last_mut())
            {
                if (*b, *p, *r) == (blt, pos, rr) && *f + v.len() as u64 == first {
                    v.extend_from_slice(&px);
                    return;
                }
            }
            self.push_op(GsOp::Image {
                blt,
                pos,
                rr,
                first,
                px,
            });
        }
    }

    /// [`Gs::image_qword`] for consecutive IMAGE qwords of one transfer, in
    /// one pass: the pixels of all qwords are unpacked together, written by
    /// one [`xfer::image_pixels`] call and appended to the record as one
    /// merged op. Leaves exactly the state that feeding the qwords one by one
    /// leaves (the per-qword path is used where that could differ: shadow
    /// renderers, a full record).
    pub fn image_qwords(&mut self, qs: &[[u8; 16]]) {
        self.flush_draws();
        let per_qword = |gs: &mut Gs| {
            for q in qs {
                gs.image_qword(q);
            }
        };
        let full_record = self.record.as_ref().is_some_and(|r| r.len() >= MAX_RECORD);
        if self.upscale.is_some() || full_record || self.reference || qs.len() < 2 {
            return per_qword(self);
        }
        if bits(self.regs[reg::TRXDIR as usize], 0, 2) != 0 {
            return;
        }
        let blt = self.regs[reg::BITBLTBUF as usize];
        let pos = self.regs[reg::TRXPOS as usize];
        let rr = self.regs[reg::TRXREG as usize];
        let dpsm = bits(blt, 56, 6) as u8;
        let Some(bpp) = mem::bpp(dpsm) else {
            self.note_format(dpsm);
            return;
        };
        let bytes = qs.as_flattened();
        // Data beyond the transfer's end: the cursor stops at width × height
        // and every further qword becomes its own record op; keep that exact
        // behaviour on the per-qword path.
        let step = (bpp as usize / 8).max(1);
        let npx = (self.trx_bytes.len() + bytes.len()) / step * if bpp == 4 { 2 } else { 1 };
        let total = bits(rr, 0, 12).max(1) * bits(rr, 32, 12);
        if self.trx_pixels + npx as u64 > total {
            return per_qword(self);
        }
        let px: Vec<u32> = match bpp {
            32 if self.trx_bytes.is_empty() => bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_le_bytes(*c))
                .collect(),
            16 if self.trx_bytes.is_empty() => bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c) as u32)
                .collect(),
            8 if self.trx_bytes.is_empty() => bytes.iter().map(|&b| b as u32).collect(),
            4 if self.trx_bytes.is_empty() => bytes
                .iter()
                .flat_map(|&b| [b as u32 & 0xF, b as u32 >> 4])
                .collect(),
            _ => {
                // 24-bit (or bytes left over): the generic byte walk.
                self.trx_bytes.extend_from_slice(bytes);
                let full = self.trx_bytes.len() / step * step;
                let mut px = Vec::with_capacity(full / step * if bpp == 4 { 2 } else { 1 });
                for c in self.trx_bytes[..full].chunks_exact(step) {
                    match bpp {
                        4 => px.extend([c[0] as u32 & 0xF, c[0] as u32 >> 4]),
                        _ => px.push(c.iter().rev().fold(0, |a, &b| a << 8 | b as u32)),
                    }
                }
                self.trx_bytes.drain(..full);
                px
            }
        };
        let first = self.trx_pixels;
        self.trx_pixels = xfer::image_pixels(&mut self.vram, blt, pos, rr, first, &px);
        if self.record.is_some() && !px.is_empty() {
            if let Some(GsOp::Image {
                blt: b,
                pos: p,
                rr: r,
                first: f,
                px: v,
            }) = self.record.as_mut().and_then(|r| r.last_mut())
            {
                if (*b, *p, *r) == (blt, pos, rr) && *f + v.len() as u64 == first {
                    v.extend_from_slice(&px);
                    return;
                }
            }
            self.push_op(GsOp::Image {
                blt,
                pos,
                rr,
                first,
                px,
            });
        }
    }

    /// [`Gs::snapshot`] at the internal resolution (D79): N× wider and
    /// taller, interleaving the real GS (sub-sample 0) and its shadows.
    pub fn snapshot_scaled(
        &self,
        pmode: u64,
        dispfb: [u64; 2],
        display: [u64; 2],
    ) -> Option<Frame> {
        let base = self.snapshot(pmode, dispfb, display)?;
        let Some(u) = self.upscale.as_ref() else {
            return Some(base);
        };
        let n = u.n as usize;
        let (w, h) = (base.width as usize, base.height as usize);
        let mut rgba = vec![0u8; w * h * n * n * 4];
        let subs = std::iter::once(base.rgba).chain(u.shadows.iter().map(|s| {
            s.snapshot(pmode, dispfb, display)
                .map_or(Vec::new(), |f| f.rgba)
        }));
        for (k, src) in subs.enumerate() {
            let (sx, sy) = (k % n, k / n);
            for (i, px) in src.as_chunks::<4>().0.iter().enumerate().take(w * h) {
                let (x, y) = (i % w, i / w);
                let o = ((y * n + sy) * w * n + x * n + sx) * 4;
                rgba[o..o + 4].copy_from_slice(px);
            }
        }
        Some(Frame {
            width: base.width * u.n,
            height: base.height * u.n,
            rgba,
        })
    }

    /// Reads the frame shown by display circuit 1 (or 2 if only it is on),
    /// from the privileged registers PMODE, DISPFB and DISPLAY.
    pub fn snapshot(&self, pmode: u64, dispfb: [u64; 2], display: [u64; 2]) -> Option<Frame> {
        let c = if pmode & 1 != 0 {
            0
        } else if pmode & 2 != 0 {
            1
        } else {
            return None;
        };
        let (fb, d) = (dispfb[c], display[c]);
        let (fbp, fbw, psm) = (
            bits(fb, 0, 9) as u32,
            bits(fb, 9, 6) as u32,
            bits(fb, 15, 5) as u8,
        );
        let (dbx, dby) = (bits(fb, 32, 11) as u32, bits(fb, 43, 11) as u32);
        let magh = bits(d, 23, 4) as u32 + 1;
        let w = ((bits(d, 32, 12) as u32 + 1) / magh).clamp(1, 2048);
        let h = (bits(d, 44, 11) as u32 + 1).clamp(1, 2048);
        if !matches!(psm, PSMCT32 | PSMCT24 | PSMCT16 | PSMCT16S) {
            return None;
        }
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let l = mem::locate(psm, fbp * 2048, fbw, dbx + x, dby + y);
                let p = l.map_or(0, |l| mem::read(&self.vram, l));
                let c = if mem::bpp(psm) == Some(16) {
                    mem::expand16(p, 0)
                } else {
                    p.to_le_bytes()
                };
                rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
        Some(Frame {
            width: w,
            height: h,
            rgba,
        })
    }
}
