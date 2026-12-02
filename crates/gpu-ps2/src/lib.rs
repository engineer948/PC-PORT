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
//! (PSMZ32/24), alpha test. Not yet: bilinear filtering,
//! mipmaps, CLUT/16-bit texture formats (counted in [`Gs::unsupported`]).
//!
//! Register numbers, bit fields and the PSMCT32 memory layout are from public
//! PS2 GS documentation as remembered — UNVERIFIED until checked against a
//! hardware capture or a second implementation (LESSONS).

pub mod gif;
pub mod mem;
pub mod png;
mod raster;

pub use mem::{PSMCT24, PSMCT32, VRAM_WORDS};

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
}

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
    /// Frame-buffer / transfer pixel formats other than PSMCT32/24.
    pub pixel_formats: Vec<u8>,
    pub local_to_host_or_local: u64,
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
}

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
            reg::TRXDIR => {
                self.trx_pixels = 0;
                self.trx_bytes.clear();
                if bits(v, 0, 2) == 1 || bits(v, 0, 2) == 2 {
                    self.unsupported.local_to_host_or_local += 1;
                }
            }
            _ => {}
        }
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

    /// Host→local image data (GIF IMAGE mode), one qword.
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
        let (dx, dy) = (bits(pos, 32, 11) as u32, bits(pos, 48, 11) as u32);
        let (w, h) = (bits(rr, 0, 12).max(1), bits(rr, 32, 12));
        let put = |gs: &mut Gs, px: u32| {
            let i = gs.trx_pixels;
            if i >= w * h {
                return;
            }
            let (x, y) = (dx + (i % w) as u32, dy + (i / w) as u32);
            let a = mem::addr(dpsm, dbp * 64, dbw, x, y);
            if let Some(a) = a {
                mem::write_px(&mut gs.vram, dpsm, a, px, 0);
            }
            gs.trx_pixels += 1;
        };
        match dpsm {
            PSMCT32 => {
                for c in q.as_chunks::<4>().0 {
                    put(self, u32::from_le_bytes(*c));
                }
            }
            PSMCT24 => {
                self.trx_bytes.extend_from_slice(q);
                let full = self.trx_bytes.len() / 3 * 3;
                let px: Vec<u32> = self.trx_bytes[..full]
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|c| u32::from_le_bytes([c[0], c[1], c[2], 0]))
                    .collect();
                self.trx_bytes.drain(..full);
                for p in px {
                    put(self, p);
                }
            }
            other => self.note_format(other),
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
        if psm != PSMCT32 && psm != PSMCT24 {
            return None;
        }
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let p =
                    mem::addr(psm, fbp * 2048, fbw, dbx + x, dby + y).map_or(0, |a| self.vram[a]);
                rgba.extend_from_slice(&[p as u8, (p >> 8) as u8, (p >> 16) as u8, 255]);
            }
        }
        Some(Frame {
            width: w,
            height: h,
            rgba,
        })
    }
}
