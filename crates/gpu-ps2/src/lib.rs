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

pub mod gif;
pub mod mem;
pub mod png;
mod raster;

pub use mem::{PSMCT16, PSMCT16S, PSMCT24, PSMCT32, PSMT4, PSMT8, VRAM_WORDS};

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
    /// Kicked primitives, recorded when `Some` (D70; capped at
    /// [`MAX_RECORD`] entries, the rest is dropped).
    pub record: Option<Vec<DrawCall>>,
}

/// Most draw calls kept by [`Gs::record`].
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

    pub(crate) fn note_format(&mut self, psm: u8) {
        if !self.unsupported.pixel_formats.contains(&psm)
            && self.unsupported.pixel_formats.len() < 16
        {
            self.unsupported.pixel_formats.push(psm);
        }
    }

    /// Writes a general register (as through A+D).
    pub fn write_reg(&mut self, addr: u8, v: u64) {
        let a = (addr & 0x7F) as usize;
        self.regs[a] = v;
        match addr {
            reg::PRIM => self.queue.clear(),
            reg::XYZ2 => self.vertex(v, true, false),
            reg::XYZF2 => self.vertex(v, true, true),
            reg::XYZ3 => self.vertex(v, false, false),
            reg::XYZF3 => self.vertex(v, false, true),
            reg::TEX0_1 | reg::TEX0_2 => self.clut_load(v),
            reg::TEX2_1 | reg::TEX2_2 => {
                // TEX2 replaces PSM and the CLUT fields of TEX0 (D47).
                let t0 = (reg::TEX0_1 + (addr - reg::TEX2_1)) as usize;
                let m = 0x3F << 20 | 0x7FF_FFFF << 37;
                self.regs[t0] = (self.regs[t0] & !m) | (v & m);
                self.clut_load(self.regs[t0]);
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
                    2 => self.local_copy(),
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

    fn vertex(&mut self, v: u64, kick: bool, fog: bool) {
        let ctxt = bits(self.attrs(), 9, 1) as usize;
        let off = self.regs[reg::XYOFFSET_1 as usize + ctxt];
        let x = bits(v, 0, 16) as i32 - bits(off, 0, 16) as i32;
        let y = bits(v, 16, 16) as i32 - bits(off, 32, 16) as i32;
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
            if let Some(rec) = self.record.as_mut().filter(|r| r.len() < MAX_RECORD) {
                let mut verts = [Vertex::default(); 3];
                let src = if prim == 5 {
                    [self.queue[0], vs[1], vs[2]].to_vec()
                } else {
                    vs.clone()
                };
                verts[..src.len()].copy_from_slice(&src);
                let r = |a: u8| self.regs[a as usize + ctxt];
                rec.push(DrawCall {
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
                });
            }
            match prim {
                0 => raster::point(self, ctxt, vs[0]),
                1 | 2 => raster::line(self, ctxt, vs[0], vs[1], gouraud),
                6 => raster::sprite(self, ctxt, vs[0], vs[1]),
                5 => raster::triangle(self, ctxt, [self.queue[0], vs[1], vs[2]], gouraud),
                3 | 4 => raster::triangle(self, ctxt, [vs[0], vs[1], vs[2]], gouraud),
                _ => {} // 7: reserved
            }
            self.prims_drawn += 1;
        }
        // Keep what the next kick needs.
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
        let psm = bits(t0, 20, 6) as u8;
        if !mem::indexed(psm) {
            return;
        }
        let cbp = bits(t0, 37, 14) as u32;
        let load = match bits(t0, 61, 3) {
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
        };
        if !load {
            return;
        }
        if bits(t0, 55, 1) == 1 {
            self.unsupported.clut_csm2 += 1;
            return;
        }
        let cpsm = bits(t0, 51, 4) as u8;
        let t4 = mem::bpp(psm) == Some(4);
        let (n, off) = if t4 {
            (16, bits(t0, 56, 5) as usize * 16)
        } else {
            (256, 0)
        };
        for i in 0..n {
            let (x, y) = if t4 {
                (i % 8, i / 8)
            } else {
                let p = (i & 0xE7) | ((i & 0x08) << 1) | ((i & 0x10) >> 1);
                (p % 16, p / 16)
            };
            let v = match cpsm {
                mem::PSMCT32 | mem::PSMCT16 | mem::PSMCT16S => {
                    let l = mem::locate(cpsm, cbp * 64, 1, x as u32, y as u32).unwrap();
                    mem::read(&self.vram, l)
                }
                other => {
                    self.note_format(other);
                    0
                }
            };
            self.clut[(off + i) & 511] = v;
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
        let (sbp, sbw, spsm) = (
            bits(blt, 0, 14) as u32 * 64,
            bits(blt, 16, 6) as u32,
            bits(blt, 24, 6) as u8,
        );
        let (dbp, dbw, dpsm) = (
            bits(blt, 32, 14) as u32 * 64,
            bits(blt, 48, 6) as u32,
            bits(blt, 56, 6) as u8,
        );
        let (Some(sb), Some(db)) = (mem::bpp(spsm), mem::bpp(dpsm)) else {
            for p in [spsm, dpsm] {
                if mem::bpp(p).is_none() {
                    self.note_format(p);
                }
            }
            return;
        };
        if sb != db {
            self.unsupported.mixed_size_copies += 1;
        }
        let (sx, sy) = (bits(pos, 0, 11) as u32, bits(pos, 16, 11) as u32);
        let (dx, dy) = (bits(pos, 32, 11) as u32, bits(pos, 48, 11) as u32);
        let dir = bits(pos, 59, 2);
        let (w, h) = (bits(rr, 0, 12) as u32, bits(rr, 32, 12) as u32);
        for j in 0..h {
            let y = if dir & 1 != 0 { h - 1 - j } else { j };
            for i in 0..w {
                let x = if dir & 2 != 0 { w - 1 - i } else { i };
                let src = mem::locate(spsm, sbp, sbw, (sx + x) & 0x7FF, (sy + y) & 0x7FF);
                let dst = mem::locate(dpsm, dbp, dbw, (dx + x) & 0x7FF, (dy + y) & 0x7FF);
                if let (Some(s), Some(d)) = (src, dst) {
                    let v = mem::read(&self.vram, s);
                    mem::write(&mut self.vram, d, v, 0);
                }
            }
        }
    }

    /// Host→local image data (GIF IMAGE mode), one qword. Pixels are packed
    /// little-endian at the format's size (24-bit formats: 3 bytes; 4-bit:
    /// low nibble first).
    pub fn image_qword(&mut self, q: &[u8; 16]) {
        if bits(self.regs[reg::TRXDIR as usize], 0, 2) != 0 {
            return;
        }
        let blt = self.regs[reg::BITBLTBUF as usize];
        let pos = self.regs[reg::TRXPOS as usize];
        let rr = self.regs[reg::TRXREG as usize];
        let (dbp, dbw, dpsm) = (
            bits(blt, 32, 14) as u32,
            bits(blt, 48, 6) as u32,
            bits(blt, 56, 6) as u8,
        );
        let Some(bpp) = mem::bpp(dpsm) else {
            self.note_format(dpsm);
            return;
        };
        let (dx, dy) = (bits(pos, 32, 11) as u32, bits(pos, 48, 11) as u32);
        let (w, h) = (bits(rr, 0, 12).max(1), bits(rr, 32, 12));
        let put = |gs: &mut Gs, px: u32| {
            let i = gs.trx_pixels;
            if i >= w * h {
                return;
            }
            let (x, y) = (dx + (i % w) as u32, dy + (i / w) as u32);
            if let Some(l) = mem::locate(dpsm, dbp * 64, dbw, x, y) {
                mem::write(&mut gs.vram, l, px, 0);
            }
            gs.trx_pixels += 1;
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
        for p in px {
            put(self, p);
        }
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
