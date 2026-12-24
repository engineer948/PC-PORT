// SPDX-License-Identifier: GPL-3.0-or-later
//! Rasterisation (D39). Coordinates are 12.4 fixed point; a pixel (i, j) is
//! sampled at (16 i, 16 j). Top-left fill rule: a pixel on a left/top edge is
//! drawn, on a right/bottom edge it is not.
//!
//! Texturing and alpha blending (D45), from public GS documentation as
//! remembered (UNVERIFIED): nearest sampling, texel = floor(coordinate);
//! TFX colour/alpha formulas and the blend equation `((A - B) * C >> 7) + D`.
//!
//! Filtering (D48, UNVERIFIED): TEX1 picks MMAG (LOD ≤ 0) or MMIN (LOD > 0),
//! LOD = K (LCM = 1) or log2(1/|q|) · 2^L + K (LCM = 0; q = 1 for FST = 1).
//! Bilinear sampling uses texel centres (coordinate − 0.5) with 4 fraction
//! bits per axis; mipmap levels are not implemented (level 0 only).

//! Speed (D78): everything that is constant per primitive is computed once
//! (`target`), triangles walk an exact per-row span instead of the whole
//! bounding box, and the hot per-pixel paths avoid redundant work. Every
//! shortcut is bit-exact; `raster/reference.rs` keeps the old implementation
//! as the oracle of a randomized differential test (`raster/tests.rs`).
//!
//! Bands (D120): a primitive is set up once ([`setup`]: registers → [`Job`])
//! and drawn by [`draw`] restricted to a set of [`Rows`], so several band
//! workers can draw one batch of jobs at the same time (`raster/par.rs`
//! decides when that is exact). VRAM is accessed as relaxed atomics
//! ([`Mem`]) so that sharing it between workers is never a data race; on
//! the targets we build for these are plain loads and stores.

use crate::{bits, mem, reg, Gs, Vertex};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

pub(crate) mod par;
#[cfg(test)]
mod reference;
#[cfg(test)]
mod tests;

/// GS memory as the rasterizer sees it: VRAM words as relaxed atomics and
/// the CLUT (read only while drawing).
#[derive(Clone, Copy)]
pub(crate) struct Mem<'a> {
    vram: &'a [AtomicU32],
    clut: &'a [u32],
}

impl<'a> Mem<'a> {
    pub(crate) fn new(vram: &'a mut [u32], clut: &'a [u32]) -> Mem<'a> {
        Mem {
            vram: atomic_view(vram),
            clut,
        }
    }

    #[inline]
    fn word(&self, i: usize) -> u32 {
        self.vram[i].load(Relaxed)
    }

    #[inline]
    fn set_word(&self, i: usize, v: u32) {
        self.vram[i].store(v, Relaxed)
    }

    /// [`mem::read`].
    #[inline]
    fn read(&self, l: mem::Loc) -> u32 {
        (self.word(l.word) >> l.shift) & l.mask()
    }

    /// [`mem::write`].
    #[inline]
    fn write(&self, l: mem::Loc, v: u32, keep: u32) {
        let m = l.mask();
        let w = self.word(l.word);
        let old = (w >> l.shift) & m;
        let new = ((old & keep) | (v & !keep)) & m;
        self.set_word(l.word, (w & !(m << l.shift)) | (new << l.shift));
    }
}

/// `v` as atomics, for as long as it is exclusively borrowed.
fn atomic_view(v: &mut [u32]) -> &[AtomicU32] {
    const _: () = assert!(std::mem::align_of::<AtomicU32>() == std::mem::align_of::<u32>());
    // SAFETY: `AtomicU32` has the size and bit validity of `u32` and (checked
    // above) its alignment; the exclusive borrow rules out any non-atomic
    // access to the words while the view lives.
    unsafe { &*(v as *mut [u32] as *const [AtomicU32]) }
}

/// log2 of the band stripe height in rows.
pub(crate) const STRIPE_LOG: u32 = 4;

/// The rows one band worker draws: stripes of 16 rows (aligned to y = 0)
/// dealt round-robin to `parts` workers. Every GS block is 8 or 16 rows
/// high and aligned, and pixels that share a memory word lie in one block
/// row group, so a word is only ever touched by one worker (`par.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rows {
    pub(crate) part: u32,
    pub(crate) parts: u32,
}

impl Rows {
    /// Every row (the serial renderer).
    pub(crate) const ALL: Rows = Rows { part: 0, parts: 1 };

    /// Whether row `y` (≥ 0) is drawn.
    #[inline]
    fn owns(self, y: i32) -> bool {
        self.parts == 1 || (y as u32 >> STRIPE_LOG) % self.parts == self.part
    }

    /// Calls `f(a, b)` for every maximal run a..=b of drawn rows inside
    /// lo..=hi (lo ≥ 0), top to bottom.
    #[inline]
    fn runs(self, lo: i32, hi: i32, mut f: impl FnMut(i32, i32)) {
        if lo > hi {
            return;
        }
        if self.parts == 1 {
            f(lo, hi);
            return;
        }
        let first = lo as u32 >> STRIPE_LOG;
        let mut s = first + (self.part + self.parts - first % self.parts) % self.parts;
        loop {
            let a = lo.max((s << STRIPE_LOG) as i32);
            if a > hi {
                return;
            }
            f(a, hi.min(((s + 1) << STRIPE_LOG) as i32 - 1));
            s += self.parts;
        }
    }
}

/// A primitive's shape: its kicked vertices.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Shape {
    Point(Vertex),
    Line(Vertex, Vertex, bool),
    Sprite(Vertex, Vertex),
    Triangle([Vertex; 3], bool),
}

/// One primitive ready to draw: its shape and the register state it was
/// kicked with ([`setup`]).
#[derive(Clone, Copy)]
pub(crate) struct Job {
    pub(crate) t: Target,
    pub(crate) shape: Shape,
}

/// Reads the registers for a primitive (counting unsupported features as
/// the immediate renderer always did).
pub(crate) fn setup(gs: &mut Gs, ctxt: usize, shape: Shape) -> Job {
    Job {
        t: target(gs, ctxt),
        shape,
    }
}

/// Draws the rows `rows` of `job`.
pub(crate) fn draw(m: Mem, job: &Job, rows: Rows) {
    let t = &job.t;
    match job.shape {
        Shape::Point(a) => point_job(m, t, a, rows),
        Shape::Line(a, b, g) => line_job(m, t, a, b, g, rows),
        Shape::Sprite(a, b) => sprite_job(m, t, a, b, rows),
        Shape::Triangle(v, g) => triangle_job(m, t, v, g, rows),
    }
}

/// Sets up and draws one primitive at once (the tests' entry point).
#[cfg(test)]
fn immediate(gs: &mut Gs, ctxt: usize, shape: Shape) {
    let job = setup(gs, ctxt, shape);
    draw(Mem::new(&mut gs.vram, &gs.clut), &job, Rows::ALL);
}

#[derive(Clone, Copy)]
pub(crate) struct Target {
    /// Frame buffer pixel locator, `None` for formats the GS does not know.
    pub(crate) loc: Option<mem::Locator>,
    mask: u32,
    pub(crate) sc: (i32, i32, i32, i32), // x0, x1, y0, y1 inclusive
    /// ALPHA register fields when blending is on (PRIM.ABE).
    alpha: Option<Blend>,
    pub(crate) tex: Option<Tex>,
    pub(crate) depth: Option<Depth>,
    /// Alpha test (TEST.ATE): ATST, AREF, AFAIL.
    atest: Option<(u64, u8, u64)>,
}

/// ALPHA register fields (A, B, C, D selectors and FIX), extracted once.
#[derive(Clone, Copy)]
struct Blend {
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    fix: i32,
}

impl Blend {
    fn new(al: u64) -> Blend {
        Blend {
            a: bits(al, 0, 2),
            b: bits(al, 2, 2),
            c: bits(al, 4, 2),
            d: bits(al, 6, 2),
            fix: bits(al, 32, 8) as i32,
        }
    }
}

/// Depth buffer and test (TEST.ZTE, ZBUF), D46.
#[derive(Clone, Copy)]
pub(crate) struct Depth {
    pub(crate) loc: mem::Locator,
    ztst: u64,
    write: bool,
}

/// Texture state of one primitive (TEX0, CLAMP, TEXA, PRIM.FST).
#[derive(Clone, Copy)]
pub(crate) struct Tex {
    pub(crate) loc: mem::Locator,
    pub(crate) w: i32,
    pub(crate) h: i32,
    tcc: bool,
    tfx: u8,
    /// CLAMP fields (WMS, WMT, MINU, MAXU, MINV, MAXV), extracted once.
    pub(crate) wms: u64,
    pub(crate) wmt: u64,
    pub(crate) minu: i32,
    pub(crate) maxu: i32,
    pub(crate) minv: i32,
    pub(crate) maxv: i32,
    texa: u64,
    fst: bool,
    /// CLUT entry format and offset (CSA) for indexed textures (D47).
    csa: usize,
    /// TEX1 fields: LCM, MMAG (linear), MMIN (0..5), L, K (signed, 1/16).
    lcm: bool,
    mmag: bool,
    mmin: u8,
    l: u32,
    k: i32,
    /// Texel source format: the CLUT entry format for indexed textures.
    indexed: bool,
    fmt: u8,
    /// `linear(tx, q)` when it does not depend on q (see [`const_linear`]).
    lin: Option<bool>,
}

/// `linear` is independent of q when LCM = 1 (LOD = K) and for FST = 1 where
/// q is the constant 1.0: log2(1.0) = 0.0 exactly, so LOD = 0.0 · 2^L + K = K
/// (K / 16 is never -0.0). Evaluating it once per primitive is therefore the
/// same value the per-pixel call would return.
fn const_linear(tx: &Tex) -> Option<bool> {
    (tx.lcm || tx.fst).then(|| linear(tx, 1.0))
}

/// Texture coordinates of a vertex in 1/16 texel units (FST = 1) or as
/// homogeneous (s, t, q) (FST = 0).
fn tc(v: &Vertex) -> [f64; 3] {
    let f = |b: u32| f32::from_bits(b) as f64;
    [f(v.stq[0]), f(v.stq[1]), f(v.stq[2])]
}

fn target(gs: &mut Gs, ctxt: usize) -> Target {
    let f = gs.regs[reg::FRAME_1 as usize + ctxt];
    let s = gs.regs[reg::SCISSOR_1 as usize + ctxt];
    let psm = bits(f, 24, 6) as u8;
    if !matches!(
        psm,
        mem::PSMCT32 | mem::PSMCT24 | mem::PSMCT16 | mem::PSMCT16S
    ) {
        gs.note_format(psm);
    }
    let attrs = gs.attrs();
    let alpha = (bits(attrs, 6, 1) == 1).then(|| Blend::new(gs.regs[reg::ALPHA_1 as usize + ctxt]));
    let tex = if bits(attrs, 4, 1) == 1 {
        let t0 = gs.regs[reg::TEX0_1 as usize + ctxt];
        let tpsm = bits(t0, 20, 6) as u8;
        if mem::bpp(tpsm).is_some() {
            let t1 = gs.regs[reg::TEX1_1 as usize + ctxt];
            let mmin = bits(t1, 6, 3) as u8;
            if bits(t1, 2, 3) > 0 && mmin >= 2 {
                gs.unsupported.mipmapped_prims += 1;
            }
            let clamp = gs.regs[reg::CLAMP_1 as usize + ctxt];
            let indexed = mem::indexed(tpsm);
            let cpsm = bits(t0, 51, 4) as u8;
            let mut tx = Tex {
                lcm: bits(t1, 0, 1) == 1,
                mmag: bits(t1, 5, 1) == 1,
                mmin,
                l: bits(t1, 19, 2) as u32,
                k: ((bits(t1, 32, 12) as i32) << 20) >> 20,
                loc: mem::Locator::new(tpsm, bits(t0, 0, 14) as u32 * 64, bits(t0, 14, 6) as u32)
                    .expect("bpp checked"),
                w: 1 << bits(t0, 26, 4).min(10),
                h: 1 << bits(t0, 30, 4).min(10),
                tcc: bits(t0, 34, 1) == 1,
                tfx: bits(t0, 35, 2) as u8,
                wms: bits(clamp, 0, 2),
                wmt: bits(clamp, 2, 2),
                minu: bits(clamp, 4, 10) as i32,
                maxu: bits(clamp, 14, 10) as i32,
                minv: bits(clamp, 24, 10) as i32,
                maxv: bits(clamp, 34, 10) as i32,
                texa: gs.regs[reg::TEXA as usize],
                fst: bits(attrs, 8, 1) == 1,
                csa: bits(t0, 56, 5) as usize,
                indexed,
                fmt: if indexed { cpsm } else { tpsm },
                lin: None,
            };
            tx.lin = if gs.force_bilinear {
                Some(true)
            } else {
                const_linear(&tx)
            };
            Some(tx)
        } else {
            gs.note_format(tpsm);
            gs.unsupported.textured_prims += 1;
            None
        }
    } else {
        None
    };
    let test = gs.regs[reg::TEST_1 as usize + ctxt];
    let zb = gs.regs[reg::ZBUF_1 as usize + ctxt];
    let zpsm = (bits(zb, 24, 4) | 0x30) as u8;
    let depth = if bits(test, 16, 1) == 1 {
        if mem::bpp(zpsm).is_some() {
            Some(Depth {
                // the Z buffer has the frame's width
                loc: mem::Locator::new(zpsm, bits(zb, 0, 9) as u32 * 2048, bits(f, 16, 6) as u32)
                    .expect("bpp checked"),
                ztst: bits(test, 17, 2),
                write: bits(zb, 32, 1) == 0,
            })
        } else {
            gs.note_format(zpsm);
            gs.unsupported.depth_tested_prims += 1;
            None
        }
    } else {
        None
    };
    let atest = (bits(test, 0, 1) == 1)
        .then(|| (bits(test, 1, 3), bits(test, 4, 8) as u8, bits(test, 12, 2)));
    Target {
        alpha,
        tex,
        depth,
        atest,
        loc: mem::Locator::new(psm, bits(f, 0, 9) as u32 * 2048, bits(f, 16, 6) as u32),
        mask: (f >> 32) as u32,
        sc: (
            bits(s, 0, 11) as i32,
            bits(s, 16, 11) as i32,
            bits(s, 32, 11) as i32,
            bits(s, 48, 11) as i32,
        ),
    }
}

fn plot(m: Mem, t: &Target, x: i32, y: i32, c: [u8; 4], z: u32, rows: Rows) {
    if x < t.sc.0 || x > t.sc.1 || y < t.sc.2 || y > t.sc.3 || x < 0 || y < 0 || !rows.owns(y) {
        return;
    }
    plot_in(m, t, x, y, c, z);
}

/// [`plot`] for a pixel already known to be inside the scissor and >= 0.
fn plot_in(m: Mem, t: &Target, x: i32, y: i32, c: [u8; 4], z: u32) {
    // Alpha test: on failure AFAIL picks what is still written
    // (0 nothing, 1 frame only, 2 Z only, 3 frame RGB only).
    let (mut write_fb, mut write_z, mut mask) = (true, true, t.mask);
    if let Some((atst, aref, afail)) = t.atest {
        let a = c[3];
        let pass = match atst {
            0 => false,
            1 => true,
            2 => a < aref,
            3 => a <= aref,
            4 => a == aref,
            5 => a >= aref,
            6 => a > aref,
            _ => a != aref,
        };
        if !pass {
            match afail {
                0 => return,
                1 => write_z = false,
                2 => write_fb = false,
                _ => {
                    write_z = false;
                    mask |= 0xFF00_0000;
                }
            }
        }
    }
    // Depth test (ZTST 0 never, 1 always, 2 ≥, 3 >) against the Z buffer;
    // z saturates at the format's maximum (D46, D47).
    if let Some(d) = &t.depth {
        let za = d.loc.at(x as u32, y as u32);
        let max = za.mask();
        let (z, old) = (z.min(max), m.read(za));
        let pass = match d.ztst {
            0 => false,
            1 => true,
            2 => z >= old,
            _ => z > old,
        };
        if !pass {
            return;
        }
        if write_z && d.write {
            if za.bits == 32 {
                // A full-word field: `mem::write(.., z, 0)` stores z as is.
                m.set_word(za.word, z);
            } else {
                m.write(za, z, 0);
            }
        }
    }
    if !write_fb {
        return;
    }
    if let Some(fl) = &t.loc {
        let l = fl.at(x as u32, y as u32);
        if l.bits == 32 {
            // Full-word field (shift 0, mask u32::MAX): `mem::read` is the
            // word and `mem::write(v, keep)` is `(old & keep) | (v & !keep)`.
            let old = m.word(l.word);
            let c = match &t.alpha {
                Some(al) => blend(al, c, old.to_le_bytes()),
                None => c,
            };
            m.set_word(l.word, (old & mask) | (u32::from_le_bytes(c) & !mask));
            return;
        }
        let old = m.read(l);
        let c16 = l.bits == 16;
        let c = match &t.alpha {
            // A 16-bit destination's alpha is 0x80 when its A bit is set.
            Some(al) if c16 => blend(al, c, mem::expand16(old, 0x80 << 32)),
            Some(al) => blend(al, c, old.to_le_bytes()),
            None => c,
        };
        if c16 {
            m.write(l, mem::pack16(c), mem::mask16(mask));
        } else {
            m.write(l, u32::from_le_bytes(c), mask);
        }
    }
}

/// `((A - B) * C >> 7) + D` per colour channel, clamped to 0..=255; the
/// source alpha is kept. A/B/D: 0 = source, 1 = destination, 2 = 0;
/// C: 0 = source alpha, 1 = destination alpha, 2 = FIX.
fn blend(al: &Blend, cs: [u8; 4], cd: [u8; 4]) -> [u8; 4] {
    let col = |sel: u64, i: usize| match sel {
        0 => cs[i] as i32,
        1 => cd[i] as i32,
        _ => 0,
    };
    let c = match al.c {
        0 => cs[3] as i32,
        1 => cd[3] as i32,
        _ => al.fix,
    };
    let mut out = cs;
    for (i, o) in out.iter_mut().enumerate().take(3) {
        let v = (((col(al.a, i) - col(al.b, i)) * c) >> 7) + col(al.d, i);
        *o = v.clamp(0, 255) as u8;
    }
    out
}

/// One wrapped texel coordinate (CLAMP: 0 repeat, 1 clamp, 2 region clamp,
/// 3 region repeat with MSK/FIX). Region clamp is `min(max(c, MIN), MAX)`,
/// so MIN > MAX (guest-controlled) gives MAX instead of a panic (D70;
/// hardware behaviour UNVERIFIED).
fn wrap(mode: u64, c: i32, size: i32, lo: i32, hi: i32) -> i32 {
    match mode {
        // `size` is a power of two (1 << 0..=10), where two's-complement
        // masking equals the Euclidean remainder, also for negative `c`.
        0 => {
            debug_assert!(size > 0 && size & (size - 1) == 0);
            c & (size - 1)
        }
        1 => c.clamp(0, size - 1),
        2 => c.max(lo).min(hi),
        _ => (c & lo) | hi,
    }
}

/// Texel colour at (u, v) in texels, after wrapping. PSMCT24 and 16-bit
/// alpha come from TEXA; indexed formats go through the CLUT (D47).
fn texel(m: Mem, t: &Tex, u: i32, v: i32) -> [u8; 4] {
    texel_wrapped(
        m,
        t,
        wrap(t.wms, u, t.w, t.minu, t.maxu),
        wrap(t.wmt, v, t.h, t.minv, t.maxv),
    )
}

/// [`texel`] for coordinates that already went through [`wrap`].
fn texel_wrapped(m: Mem, t: &Tex, u: i32, v: i32) -> [u8; 4] {
    let l = t.loc.at(u as u32 & 0x7FF, v as u32 & 0x7FF);
    let raw = m.read(l);
    let (raw, fmt) = if t.indexed {
        let i = if l.bits == 4 {
            t.csa * 16 + raw as usize
        } else {
            raw as usize
        };
        (m.clut[i & 511], t.fmt)
    } else {
        (raw, t.fmt)
    };
    if mem::bpp(fmt) == Some(16) {
        return mem::expand16(raw, t.texa);
    }
    let mut c = raw.to_le_bytes();
    if fmt == mem::PSMCT24 || fmt == mem::PSMZ24 {
        let aem = bits(t.texa, 15, 1) == 1;
        c[3] = if aem && c[..3] == [0, 0, 0] {
            0
        } else {
            bits(t.texa, 0, 8) as u8
        };
    }
    c
}

/// Texture function: colour `f` (fragment) combined with texel `t`.
fn tfx(tx: &Tex, t: [u8; 4], f: [u8; 4]) -> [u8; 4] {
    let m = |a: u8, b: u8| ((a as u32 * b as u32) >> 7).min(255) as u8;
    let mut o = [0u8; 4];
    for i in 0..3 {
        o[i] = match tx.tfx {
            1 => t[i],                                                    // DECAL
            2 | 3 => (m(t[i], f[i]) as u32 + f[3] as u32).min(255) as u8, // HIGHLIGHT(2)
            _ => m(t[i], f[i]),                                           // MODULATE
        };
    }
    o[3] = match (tx.tfx, tx.tcc) {
        (_, false) => f[3],
        (0, true) => m(t[3], f[3]),
        (2, true) => (t[3] as u32 + f[3] as u32).min(255) as u8,
        (_, true) => t[3],
    };
    o
}

/// Shades one pixel: texture lookup at coordinates `c` (see [`tc`]; for
/// FST = 1 `c[0..2]` are 1/16 texels and `c[2]` = 1).
fn shade(m: Mem, t: &Target, c: [f64; 3], f: [u8; 4]) -> [u8; 4] {
    let Some(tx) = &t.tex else { return f };
    let (u, v) = if tx.fst {
        (c[0] / 16.0, c[1] / 16.0)
    } else if c[2] != 0.0 {
        (c[0] / c[2] * tx.w as f64, c[1] / c[2] * tx.h as f64)
    } else {
        (0.0, 0.0)
    };
    let q = if tx.fst { 1.0 } else { c[2].abs() };
    let tc = if tx.lin.unwrap_or_else(|| linear(tx, q)) {
        bilinear(m, tx, u, v)
    } else {
        texel(m, tx, floor_i32(u), floor_i32(v))
    };
    tfx(tx, tc, f)
}

/// `c.floor() as i32` (saturating, NaN = 0) without the libm `floor` call
/// the baseline x86-64 target needs. Inside (-2^31, 2^31) the truncating cast
/// is exact and floor differs from it only for negative non-integers, by one;
/// everything else (huge, NaN, infinities) takes the original expression.
#[inline]
fn floor_i32(c: f64) -> i32 {
    if c > -2147483648.0 && c < 2147483648.0 {
        let t = c as i32;
        if (t as f64) > c {
            t - 1
        } else {
            t
        }
    } else {
        c.floor() as i32
    }
}

/// Whether TEX1 asks for bilinear sampling at interpolated `q` (> 0).
fn linear(tx: &Tex, q: f64) -> bool {
    let k = tx.k as f64 / 16.0;
    let lod = if tx.lcm || q == 0.0 {
        k
    } else {
        (1.0 / q).log2() * (1u32 << tx.l) as f64 + k
    };
    if lod <= 0.0 {
        tx.mmag
    } else {
        // 1 LINEAR, 4/5 LINEAR_MIPMAP_* (base level only, see module doc).
        matches!(tx.mmin, 1 | 4 | 5)
    }
}

/// Bilinear sample at (u, v) texels: the four texels around the point
/// (u − 0.5, v − 0.5), each wrapped by CLAMP, weighted in 1/16 steps.
fn bilinear(m: Mem, tx: &Tex, u: f64, v: f64) -> [u8; 4] {
    let fix = |c: f64| floor_i32(c * 16.0).wrapping_sub(8);
    let (uu, vv) = (fix(u), fix(v));
    let (u0, v0) = (uu >> 4, vv >> 4);
    let (fu, fv) = ((uu & 15) as u32, (vv & 15) as u32);
    // Each wrapped coordinate is shared by two of the four texels, so wrap
    // each of the four distinct ones once (`wrap` is a pure function).
    let wu = [
        wrap(tx.wms, u0, tx.w, tx.minu, tx.maxu),
        wrap(tx.wms, u0 + 1, tx.w, tx.minu, tx.maxu),
    ];
    let wv = [
        wrap(tx.wmt, v0, tx.h, tx.minv, tx.maxv),
        wrap(tx.wmt, v0 + 1, tx.h, tx.minv, tx.maxv),
    ];
    let t = [
        texel_wrapped(m, tx, wu[0], wv[0]),
        texel_wrapped(m, tx, wu[1], wv[0]),
        texel_wrapped(m, tx, wu[0], wv[1]),
        texel_wrapped(m, tx, wu[1], wv[1]),
    ];
    let w = [
        (16 - fu) * (16 - fv),
        fu * (16 - fv),
        (16 - fu) * fv,
        fu * fv,
    ];
    std::array::from_fn(|i| ((0..4).map(|n| t[n][i] as u32 * w[n]).sum::<u32>() >> 8) as u8)
}

/// Texture coordinates of `v` for the target's mode (see [`shade`]).
fn coords(t: &Target, v: &Vertex) -> [f64; 3] {
    match &t.tex {
        Some(tx) if tx.fst => [v.u as f64, v.v as f64, 1.0],
        _ => tc(v),
    }
}

/// First pixel index ≥ the 12.4 coordinate `v` (pixels sampled at 16 i).
fn ceil_px(v: i32) -> i32 {
    (v + 15).div_euclid(16)
}

#[cfg(test)]
pub fn sprite(gs: &mut Gs, ctxt: usize, a: Vertex, b: Vertex) {
    immediate(gs, ctxt, Shape::Sprite(a, b));
}

fn sprite_job(m: Mem, t: &Target, a: Vertex, b: Vertex, rows: Rows) {
    let (x0, x1) = (a.x.min(b.x), a.x.max(b.x));
    let (y0, y1) = (a.y.min(b.y), a.y.max(b.y));
    // Clip to the scissor before looping (sprites can be huge).
    let (px0, px1) = (ceil_px(x0).max(t.sc.0), (ceil_px(x1) - 1).min(t.sc.1));
    let (py0, py1) = (ceil_px(y0).max(t.sc.2), (ceil_px(y1) - 1).min(t.sc.3));
    // Texture coordinates run linearly from vertex a to vertex b.
    let (ca, cb) = (coords(t, &a), coords(t, &b));
    let at = |p: i32, p0: i32, p1: i32, i: usize, sw: bool| {
        let (c0, c1) = if sw { (cb[i], ca[i]) } else { (ca[i], cb[i]) };
        if p1 == p0 {
            c0
        } else {
            c0 + (c1 - c0) * (16 * p - p0) as f64 / (p1 - p0) as f64
        }
    };
    let (swx, swy) = (a.x > b.x, a.y > b.y);
    // The coordinates are separable: u depends on x only, v on y only and q
    // is constant, so each is evaluated once (same expression as before)
    // instead of once per pixel. Clamped to the scissor, so at most 2048.
    let textured = t.tex.is_some();
    let cu: Vec<f64> = if textured {
        (px0..=px1).map(|x| at(x, x0, x1, 0, swx)).collect()
    } else {
        Vec::new()
    };
    let q = if swx { cb[2] } else { ca[2] };
    rows.runs(py0, py1, |ra, rb| {
        for y in ra..=rb {
            if !textured {
                // No texture: every pixel is the flat colour (inside the
                // scissor by construction, so no bounds test).
                for x in px0..=px1 {
                    plot_in(m, t, x, y, b.rgba, b.z);
                }
                continue;
            }
            let cv = at(y, y0, y1, 1, swy);
            for (i, x) in (px0..=px1).enumerate() {
                let px = shade(m, t, [cu[i], cv, q], b.rgba);
                plot_in(m, t, x, y, px, b.z);
            }
        }
    });
}

#[cfg(test)]
pub fn point(gs: &mut Gs, ctxt: usize, a: Vertex) {
    immediate(gs, ctxt, Shape::Point(a));
}

fn point_job(m: Mem, t: &Target, a: Vertex, rows: Rows) {
    plot(m, t, (a.x + 8) >> 4, (a.y + 8) >> 4, a.rgba, a.z, rows);
}

fn lerp(c0: [u8; 4], c1: [u8; 4], num: i64, den: i64) -> [u8; 4] {
    if den == 0 {
        return c1;
    }
    std::array::from_fn(|i| (c0[i] as i64 + (c1[i] as i64 - c0[i] as i64) * num / den) as u8)
}

#[cfg(test)]
pub fn line(gs: &mut Gs, ctxt: usize, a: Vertex, b: Vertex, gouraud: bool) {
    immediate(gs, ctxt, Shape::Line(a, b, gouraud));
}

fn line_job(m: Mem, t: &Target, a: Vertex, b: Vertex, gouraud: bool, rows: Rows) {
    let (x0, y0, x1, y1) = (
        (a.x + 8) >> 4,
        (a.y + 8) >> 4,
        (b.x + 8) >> 4,
        (b.y + 8) >> 4,
    );
    let n = (x1 - x0).abs().max((y1 - y0).abs()).min(4096);
    // The last pixel is not drawn (like the hardware's half-open lines).
    for i in 0..n.max(1) {
        let (x, y) = if n == 0 {
            (x0, y0)
        } else {
            (x0 + (x1 - x0) * i / n, y0 + (y1 - y0) * i / n)
        };
        let c = if gouraud {
            lerp(a.rgba, b.rgba, i as i64, n as i64)
        } else {
            b.rgba
        };
        let z = if n == 0 {
            b.z
        } else {
            (a.z as i64 + (b.z as i64 - a.z as i64) * i as i64 / n as i64) as u32
        };
        plot(m, t, x, y, c, z, rows);
    }
}

#[cfg(test)]
pub fn triangle(gs: &mut Gs, ctxt: usize, v: [Vertex; 3], gouraud: bool) {
    immediate(gs, ctxt, Shape::Triangle(v, gouraud));
}

fn triangle_job(m: Mem, t: &Target, v: [Vertex; 3], gouraud: bool, rows: Rows) {
    let e = |a: Vertex, b: Vertex, px: i64, py: i64| -> i64 {
        (b.x as i64 - a.x as i64) * (py - a.y as i64)
            - (b.y as i64 - a.y as i64) * (px - a.x as i64)
    };
    let area = e(v[0], v[1], v[2].x as i64, v[2].y as i64);
    if area == 0 {
        return;
    }
    let flat = v[2].rgba; // flat shading uses the last vertex's colour
                          // Orient counter-clockwise in the edge-function sense.
    let v = if area < 0 { [v[0], v[2], v[1]] } else { v };
    let area = area.abs();
    let minx = ceil_px(v.iter().map(|p| p.x).min().unwrap()).max(t.sc.0);
    let maxx = (ceil_px(v.iter().map(|p| p.x).max().unwrap()) - 1).min(t.sc.1);
    let miny = ceil_px(v.iter().map(|p| p.y).min().unwrap()).max(t.sc.2);
    let maxy = (ceil_px(v.iter().map(|p| p.y).max().unwrap()) - 1).min(t.sc.3);
    // Top-left rule: an edge is "inclusive" if it is a top or left edge.
    // With this winding a top edge runs left → right and a left edge upwards.
    let incl = |a: Vertex, b: Vertex| (a.y == b.y && b.x > a.x) || b.y < a.y;
    let edges = [(v[1], v[2]), (v[2], v[0]), (v[0], v[1])];
    let cs: [[f64; 3]; 3] = std::array::from_fn(|k| coords(t, &v[k]));

    // Edge function k at pixel (px, py) is exactly
    //   w_k = ca_k + sx_k * px,   ca_k = dx_k * (16 py - a.y) + dy_k * a.x,
    //   sx_k = -16 * dy_k         (dx = b.x - a.x, dy = b.y - a.y),
    // all in i64 (|coordinates| < 2^17 from the 16-bit XYZ registers minus
    // XYOFFSET, so every product is far below 2^63), i.e. the very same
    // integers the per-pixel `e()` produced. A pixel is inside iff
    // w_k >= thr_k for all k, where thr_k = 0 for top/left edges (w = 0 is
    // drawn) and 1 otherwise (need w > 0).
    let dx: [i64; 3] = std::array::from_fn(|k| edges[k].1.x as i64 - edges[k].0.x as i64);
    let dy: [i64; 3] = std::array::from_fn(|k| edges[k].1.y as i64 - edges[k].0.y as i64);
    let sx: [i64; 3] = dy.map(|d| -16 * d);
    let thr: [i64; 3] = std::array::from_fn(|k| i64::from(!incl(edges[k].0, edges[k].1)));
    let row_base = |py: i32| -> [i64; 3] {
        std::array::from_fn(|k| {
            dx[k] * (16 * py as i64 - edges[k].0.y as i64) + dy[k] * edges[k].0.x as i64
        })
    };

    // Per-primitive decisions (each only skips work whose result is unused
    // or provably equal to what the general formula gives).
    let textured = t.tex.is_some();
    let fst = t.tex.as_ref().is_some_and(|tx| tx.fst);
    // Z is only consumed by the depth test.
    let need_z = t.depth.is_some();
    // Inside the triangle w_k >= 0 and w_0 + w_1 + w_2 = area (the sum of
    // the three edge functions is the area expression itself), so
    // sum(w_k * z_k) <= area * (2^32 - 1): fits i64 when area < 2^31 and is
    // then non-negative, making the i64 quotient identical to the i128 one.
    let z_small = area < 1 << 31;
    let z_const = v[0].z == v[1].z && v[1].z == v[2].z; // sum(w_k) z / area = z
    let chan_const: [bool; 4] =
        std::array::from_fn(|i| v[0].rgba[i] == v[1].rgba[i] && v[1].rgba[i] == v[2].rgba[i]);

    rows.runs(miny, maxy, |ra, rb| {
        let mut base = row_base(ra);
        for py in ra..=rb {
            // Exact [lo, hi] of the pixels with all three tests passing.
            let (mut lo, mut hi) = (minx as i64, maxx as i64);
            for k in 0..3 {
                let (c, s) = (base[k], sx[k]);
                if s == 0 {
                    if c < thr[k] {
                        hi = lo - 1;
                    }
                } else if s > 0 {
                    // c + s*px >= thr  <=>  px >= ceil((thr - c) / s)
                    lo = lo.max((thr[k] - c + s - 1).div_euclid(s));
                } else {
                    // c + s*px >= thr  <=>  px <= floor((c - thr) / -s)
                    hi = hi.min((c - thr[k]).div_euclid(-s));
                }
            }
            if lo <= hi {
                let mut w: [i64; 3] = std::array::from_fn(|k| base[k] + sx[k] * lo);
                for px in lo as i32..=hi as i32 {
                    let c = if gouraud {
                        std::array::from_fn(|i| {
                            if chan_const[i] {
                                // sum(w_k) c / area = c exactly.
                                return v[0].rgba[i];
                            }
                            let s: i64 = (0..3).map(|k| w[k] * v[k].rgba[i] as i64).sum();
                            (s / area).clamp(0, 255) as u8
                        })
                    } else {
                        flat
                    };
                    // Edge weight k belongs to the vertex opposite edge k.
                    // Same float expression and order as ever (no stepping).
                    let c = if textured {
                        let tcs = std::array::from_fn(|i| {
                            if fst && i == 2 {
                                return 0.0; // q is 1.0 for FST, never read
                            }
                            (0..3).map(|k| w[k] as f64 * cs[k][i]).sum::<f64>() / area as f64
                        });
                        shade(m, t, tcs, c)
                    } else {
                        c
                    };
                    let z = if !need_z {
                        0
                    } else if z_const {
                        v[0].z
                    } else if z_small {
                        ((0..3).map(|k| w[k] * v[k].z as i64).sum::<i64>() / area) as u32
                    } else {
                        ((0..3).map(|k| w[k] as i128 * v[k].z as i128).sum::<i128>() / area as i128)
                            .clamp(0, u32::MAX as i128) as u32
                    };
                    plot_in(m, t, px, py, c, z);
                    for k in 0..3 {
                        w[k] += sx[k];
                    }
                }
            }
            for k in 0..3 {
                base[k] += 16 * dx[k];
            }
        }
    });
}
