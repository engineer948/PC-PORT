// SPDX-License-Identifier: GPL-3.0-or-later
//! Draw-call records for the compute rasterizer (DECISIONS D70).
//!
//! [`pack`] turns a recorded GS primitive ([`DrawCall`]) into the fixed
//! [`PRIM_WORDS`]-word record read by `shaders/raster.comp`, with the
//! register fields decoded exactly like `gpu-ps2/src/raster.rs` (`target`),
//! and the dispatch rectangle clipped like the reference's loops. Since D72
//! the record also carries alpha blending (ALPHA), the alpha/depth test
//! (TEST, ZBUF, vertex Z) and the CLUT fields of indexed textures. Calls the
//! shader cannot draw yet (lines, unknown formats) return [`Skip`].

use pc_port_gpu_ps2::{mem, DrawCall};

/// Words per primitive record (keep in sync with `raster.comp`).
pub const PRIM_WORDS: usize = 80;

pub(crate) const W_FLAGS: usize = 0;
pub(crate) const W_FPSM: usize = 1;
pub(crate) const W_FBASE: usize = 2;
pub(crate) const W_FBW: usize = 3;
pub(crate) const W_FMASK: usize = 4;
pub(crate) const W_SC: usize = 5;
pub(crate) const W_ORIGIN: usize = 9;
pub(crate) const W_EXTENT: usize = 11; // and 12
pub(crate) const W_TPSM: usize = 13;
pub(crate) const W_TBASE: usize = 14;
pub(crate) const W_TBW: usize = 15;
pub(crate) const W_TW: usize = 16;
pub(crate) const W_TH: usize = 17;
pub(crate) const W_TFX: usize = 18;
pub(crate) const W_WRAP: usize = 19;
pub(crate) const W_TA0: usize = 25;
pub(crate) const W_TA1: usize = 26;
pub(crate) const W_AEM: usize = 27;
pub(crate) const W_MMIN: usize = 28;
pub(crate) const W_L: usize = 29;
pub(crate) const W_K: usize = 30;
pub(crate) const W_FIX: usize = 31;
pub(crate) const W_VERT: usize = 32;
pub(crate) const W_Z: usize = 56;
pub(crate) const W_ZPSM: usize = 59;
pub(crate) const W_ZBASE: usize = 60;
pub(crate) const W_TEST: usize = 61;
pub(crate) const W_CPSM: usize = 62;
pub(crate) const W_CSA: usize = 63;
/// CLUT snapshot index (set by the caller, see [`set_clut`]).
pub(crate) const W_CLUT: usize = 64;
pub(crate) const W_ALPHA: usize = 65;

pub(crate) const KIND_POINT: u32 = 0;
pub(crate) const KIND_SPRITE: u32 = 1;
pub(crate) const KIND_TRIANGLE: u32 = 2;
pub(crate) const KIND_LINE: u32 = 3;
pub(crate) const F_GOURAUD: u32 = 1 << 4;
pub(crate) const F_TEX: u32 = 1 << 5;
pub(crate) const F_FST: u32 = 1 << 6;
pub(crate) const F_TCC: u32 = 1 << 7;
pub(crate) const F_LCM: u32 = 1 << 8;
pub(crate) const F_MMAG: u32 = 1 << 9;
pub(crate) const F_ABE: u32 = 1 << 10;
pub(crate) const F_ZTE: u32 = 1 << 11;
pub(crate) const F_ATE: u32 = 1 << 12;
pub(crate) const F_ZWRITE: u32 = 1 << 13;

/// Why a draw call is not drawn by the compute rasterizer (yet).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Skip {
    /// The reserved PRIM type 7.
    Reserved,
    /// Frame format without a memory layout (unknown PSM value).
    FrameFormat(u8),
    /// Texture format without a memory layout (unknown PSM value).
    TextureFormat(u8),
    /// Nothing to draw (degenerate or fully clipped): the reference draws
    /// nothing either.
    Empty,
}

/// A packed primitive and its dispatch size in pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packed {
    pub words: [u32; PRIM_WORDS],
    /// Pixels covered by the dispatch (8×8 work groups over this).
    pub width: u32,
    pub height: u32,
}

fn bits(v: u64, lo: u32, n: u32) -> u64 {
    (v >> lo) & ((1u64 << n) - 1)
}

/// Points a packed record at CLUT snapshot `slot` (512 words each).
pub fn set_clut(words: &mut [u32; PRIM_WORDS], slot: u32) {
    words[W_CLUT] = slot;
}

/// Flag of a VRAM patch record (D82; must match `raster.comp`).
pub(crate) const F_PATCH: u32 = 1 << 31;

/// Most triples one patch dispatch covers (4096 × 512 invocations).
pub const MAX_PATCH: usize = 4096 * 512;

/// A record that applies `count` (word, mask, value) triples stored at
/// `offset` in the CLUT/side-data buffer: `vram[w] = (vram[w] & !m) | (v & m)`.
/// Words must be unique within one patch (they run in parallel).
pub fn patch(offset: u32, count: u32) -> Packed {
    let mut words = [0u32; PRIM_WORDS];
    words[W_FLAGS] = F_PATCH;
    words[1] = offset;
    words[2] = count;
    let width = count.clamp(1, 4096);
    let height = count.div_ceil(4096).max(1);
    words[W_EXTENT] = width;
    words[W_EXTENT + 1] = height;
    Packed {
        words,
        width,
        height,
    }
}

/// Flag of a host→local image record (D82; must match `raster.comp`).
pub(crate) const F_IMAGE: u32 = 1 << 30;

/// Records that write host→local image pixels on the GPU: `px` (already
/// stored at `offset` of the side-data buffer) go to pixels `first..` of the
/// TRXREG rectangle. `None` when the rectangle crosses the 2048 edge (pixels
/// may then alias; use [`image_patch`]). Returns the records and the number
/// of pixels used (the rest lies past the rectangle).
pub fn image_records(
    blt: u64,
    pos: u64,
    rr: u64,
    first: u64,
    offset: u32,
    px: usize,
) -> Option<(Vec<Packed>, usize)> {
    let b = |v: u64, lo: u32, n: u32| (v >> lo) & ((1u64 << n) - 1);
    let (dbp, dbw, dpsm) = (
        b(blt, 32, 14) as u32,
        b(blt, 48, 6) as u32,
        b(blt, 56, 6) as u8,
    );
    let (dx, dy) = (b(pos, 32, 11) as u32, b(pos, 48, 11) as u32);
    let (w, h) = (b(rr, 0, 12).max(1), b(rr, 32, 12));
    if dx as u64 + w > 2048 || dy as u64 + h > 2048 || mem::bpp(dpsm).is_none() {
        return None;
    }
    let n = (px as u64).min((w * h).saturating_sub(first)) as usize;
    let mut recs = Vec::new();
    let mut k = 0;
    while k < n {
        let c = (n - k).min(MAX_PATCH);
        let mut words = [0u32; PRIM_WORDS];
        words[W_FLAGS] = F_IMAGE;
        words[1] = offset + k as u32;
        words[2] = c as u32;
        words[3] = dpsm as u32;
        words[4] = dbp * 64;
        words[5] = dbw;
        words[6] = dx;
        words[7] = dy;
        words[8] = w as u32;
        words[9] = (first + k as u64) as u32;
        let width = (c as u32).clamp(1, 4096);
        let height = (c as u32).div_ceil(4096).max(1);
        words[W_EXTENT] = width;
        words[W_EXTENT + 1] = height;
        recs.push(Packed {
            words,
            width,
            height,
        });
        k += c;
    }
    Some((recs, n))
}

/// The patch triples of host→local image pixels (`xfer::image_pixels`
/// semantics: pixel `first + k` of the TRXREG rectangle gets `px[k]`), one
/// per touched word, later pixels winning. Appended to `out`; returns the
/// number of triples and the next pixel index.
pub fn image_patch(
    blt: u64,
    pos: u64,
    rr: u64,
    first: u64,
    px: &[u32],
    out: &mut Vec<u32>,
) -> (usize, u64) {
    let b = |v: u64, lo: u32, n: u32| (v >> lo) & ((1u64 << n) - 1);
    let (dbp, dbw, dpsm) = (
        b(blt, 32, 14) as u32,
        b(blt, 48, 6) as u32,
        b(blt, 56, 6) as u8,
    );
    let (dx, dy) = (b(pos, 32, 11) as u32, b(pos, 48, 11) as u32);
    let (w, h) = (b(rr, 0, 12).max(1), b(rr, 32, 12));
    let start = out.len();
    // word → index of its triple in `out`
    let mut seen: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
    let mut i = first;
    for &p in px {
        if i >= w * h {
            break;
        }
        let (x, y) = (dx + (i % w) as u32, dy + (i / w) as u32);
        if let Some(l) = mem::locate(dpsm, dbp * 64, dbw, x, y) {
            let m = l.mask() << l.shift;
            let v = (p & l.mask()) << l.shift;
            let word = l.word as u32;
            match seen.get(&word) {
                Some(&k) => {
                    out[k + 1] |= m;
                    out[k + 2] = (out[k + 2] & !m) | v;
                }
                None => {
                    seen.insert(word, out.len());
                    out.extend_from_slice(&[word, m, v]);
                }
            }
        }
        i += 1;
    }
    ((out.len() - start) / 3, i)
}

/// Flag of a CLUT load record (D86; must match `raster.comp`).
pub(crate) const F_CLUTLOAD: u32 = 1 << 29;

/// A record that performs the CSM1 CLUT load of TEX0 `t0` on the GPU
/// (`xfer::load_clut` semantics): CLUT snapshot `new` (512 words at
/// `512 * new` of the side-data buffer) = snapshot `prev` with the loaded
/// entries replaced by VRAM contents (0 for an unknown CLUT format).
pub fn clut_load(t0: u64, prev: u32, new: u32) -> Packed {
    let psm = bits(t0, 20, 6) as u8;
    let t4 = mem::bpp(psm) == Some(4);
    let mut words = [0u32; PRIM_WORDS];
    words[W_FLAGS] = F_CLUTLOAD;
    words[1] = prev * 512;
    words[2] = new * 512;
    words[3] = bits(t0, 51, 4) as u32;
    words[4] = bits(t0, 37, 14) as u32 * 64;
    words[5] = t4 as u32;
    words[6] = if t4 { bits(t0, 56, 5) as u32 * 16 } else { 0 };
    // 512 invocations: entry = y * 64 + x.
    words[W_EXTENT] = 64;
    words[W_EXTENT + 1] = 8;
    Packed {
        words,
        width: 64,
        height: 8,
    }
}

/// Flag of a local→local copy record (D86; must match `raster.comp`).
pub(crate) const F_COPY: u32 = 1 << 28;

/// A record that copies the TRXREG rectangle of a local→local transfer on
/// the GPU, all pixels in parallel. Only valid when the order does not
/// matter (see `hwbatch::gpu_copy_ok`): no coordinate wraps at 2048, source
/// and destination share no word, destination pixels are distinct. `None`
/// for unknown formats (nothing is copied).
pub fn copy_record(blt: u64, pos: u64, rr: u64) -> Option<Packed> {
    let (spsm, dpsm) = (bits(blt, 24, 6) as u8, bits(blt, 56, 6) as u8);
    mem::bpp(spsm)?;
    mem::bpp(dpsm)?;
    let (w, h) = (bits(rr, 0, 12) as u32, bits(rr, 32, 12) as u32);
    let mut words = [0u32; PRIM_WORDS];
    words[W_FLAGS] = F_COPY;
    words[1] = spsm as u32;
    words[2] = bits(blt, 0, 14) as u32 * 64;
    words[3] = bits(blt, 16, 6) as u32;
    words[4] = bits(pos, 0, 11) as u32;
    words[5] = bits(pos, 16, 11) as u32;
    words[6] = dpsm as u32;
    words[7] = bits(blt, 32, 14) as u32 * 64;
    words[8] = bits(blt, 48, 6) as u32;
    words[9] = bits(pos, 32, 11) as u32;
    words[10] = bits(pos, 48, 11) as u32;
    words[W_EXTENT] = w;
    words[W_EXTENT + 1] = h;
    Some(Packed {
        words,
        width: w,
        height: h,
    })
}

/// Whether the packed record samples the CLUT (indexed texture).
pub fn uses_clut(words: &[u32; PRIM_WORDS]) -> bool {
    words[W_FLAGS] & (F_PATCH | F_IMAGE | F_CLUTLOAD | F_COPY) == 0
        && words[W_FLAGS] & F_TEX != 0
        && mem::indexed(words[W_TPSM] as u8)
}

/// First pixel index ≥ the 12.4 coordinate `v` (pixels sampled at 16 i).
fn ceil_px(v: i32) -> i32 {
    (v + 15).div_euclid(16)
}

/// Packs `call` or says why it cannot be drawn on the GPU.
pub fn pack(call: &DrawCall) -> Result<Packed, Skip> {
    let a = call.attrs;
    let kind = match call.prim {
        0 => KIND_POINT,
        3..=5 => KIND_TRIANGLE,
        6 => KIND_SPRITE,
        1 | 2 => KIND_LINE,
        _ => return Err(Skip::Reserved),
    };
    let fpsm = bits(call.frame, 24, 6) as u8;
    if mem::bpp(fpsm).is_none() {
        return Err(Skip::FrameFormat(fpsm));
    }
    let mut w = [0u32; PRIM_WORDS];
    let mut flags = kind;
    if bits(a, 3, 1) == 1 {
        flags |= F_GOURAUD;
    }
    if bits(a, 6, 1) == 1 {
        flags |= F_ABE;
        w[W_ALPHA] = bits(call.alpha, 0, 8) as u32;
        w[W_FIX] = bits(call.alpha, 32, 8) as u32;
    }
    let test = call.test;
    w[W_TEST] = bits(test, 0, 19) as u32;
    if bits(test, 0, 1) == 1 {
        flags |= F_ATE;
    }
    // Depth test with an unknown Z format: the reference draws untested.
    let zpsm = (bits(call.zbuf, 24, 4) | 0x30) as u8;
    if bits(test, 16, 1) == 1 && mem::bpp(zpsm).is_some() {
        flags |= F_ZTE;
        if bits(call.zbuf, 32, 1) == 0 {
            flags |= F_ZWRITE;
        }
        w[W_ZPSM] = zpsm as u32;
        w[W_ZBASE] = bits(call.zbuf, 0, 9) as u32 * 2048;
    }
    // Textures on points and lines are not sampled by the reference (D45).
    let tex = bits(a, 4, 1) == 1 && !matches!(kind, KIND_POINT | KIND_LINE);
    if tex {
        let t0 = call.tex0;
        let tpsm = bits(t0, 20, 6) as u8;
        if mem::bpp(tpsm).is_none() {
            return Err(Skip::TextureFormat(tpsm));
        }
        w[W_CPSM] = bits(t0, 51, 4) as u32;
        w[W_CSA] = bits(t0, 56, 5) as u32;
        let t1 = call.tex1;
        flags |= F_TEX;
        if bits(a, 8, 1) == 1 {
            flags |= F_FST;
        }
        if bits(t0, 34, 1) == 1 {
            flags |= F_TCC;
        }
        if bits(t1, 0, 1) == 1 {
            flags |= F_LCM;
        }
        if bits(t1, 5, 1) == 1 {
            flags |= F_MMAG;
        }
        w[W_TPSM] = tpsm as u32;
        w[W_TBASE] = bits(t0, 0, 14) as u32 * 64;
        w[W_TBW] = bits(t0, 14, 6) as u32;
        w[W_TW] = 1 << bits(t0, 26, 4).min(10);
        w[W_TH] = 1 << bits(t0, 30, 4).min(10);
        w[W_TFX] = bits(t0, 35, 2) as u32;
        let cl = call.clamp;
        let wrap = [
            bits(cl, 0, 2),
            bits(cl, 2, 2),
            bits(cl, 4, 10),
            bits(cl, 14, 10),
            bits(cl, 24, 10),
            bits(cl, 34, 10),
        ];
        for (i, v) in wrap.into_iter().enumerate() {
            w[W_WRAP + i] = v as u32;
        }
        w[W_TA0] = bits(call.texa, 0, 8) as u32;
        w[W_TA1] = bits(call.texa, 32, 8) as u32;
        w[W_AEM] = bits(call.texa, 15, 1) as u32;
        w[W_MMIN] = bits(t1, 6, 3) as u32;
        w[W_L] = bits(t1, 19, 2) as u32;
        w[W_K] = (((bits(t1, 32, 12) as i32) << 20) >> 20) as u32;
    }
    w[W_FLAGS] = flags;
    w[W_FPSM] = fpsm as u32;
    w[W_FBASE] = bits(call.frame, 0, 9) as u32 * 2048;
    w[W_FBW] = bits(call.frame, 16, 6) as u32;
    w[W_FMASK] = (call.frame >> 32) as u32;
    let s = call.scissor;
    let sc = [
        bits(s, 0, 11) as i32,
        bits(s, 16, 11) as i32,
        bits(s, 32, 11) as i32,
        bits(s, 48, 11) as i32,
    ];
    for (i, v) in sc.into_iter().enumerate() {
        w[W_SC + i] = v as u32;
    }
    for (k, v) in call.verts.iter().enumerate() {
        let b = W_VERT + 8 * k;
        w[b] = v.x as u32;
        w[b + 1] = v.y as u32;
        w[b + 2] = u32::from_le_bytes(v.rgba);
        w[b + 3] = v.u as u32;
        w[b + 4] = v.v as u32;
        w[b + 5..b + 8].copy_from_slice(&v.stq);
        w[W_Z + k] = v.z;
    }
    // Dispatch rectangle: the reference's loop bounds (scissor-clipped).
    let v = &call.verts;
    let (x0, x1, y0, y1) = match kind {
        KIND_POINT => {
            let (x, y) = ((v[0].x + 8) >> 4, (v[0].y + 8) >> 4);
            (x, x, y, y)
        }
        KIND_LINE => {
            // One invocation per line pixel (the shader clips each one).
            let (x0, y0) = ((v[0].x + 8) >> 4, (v[0].y + 8) >> 4);
            let (x1, y1) = ((v[1].x + 8) >> 4, (v[1].y + 8) >> 4);
            let n = (x1 - x0).abs().max((y1 - y0).abs()).clamp(1, 4096);
            w[W_FLAGS] = flags;
            w[W_EXTENT] = n as u32;
            w[W_EXTENT + 1] = 1;
            return Ok(Packed {
                words: w,
                width: n as u32,
                height: 1,
            });
        }
        KIND_SPRITE => {
            let (lx, hx) = (v[0].x.min(v[1].x), v[0].x.max(v[1].x));
            let (ly, hy) = (v[0].y.min(v[1].y), v[0].y.max(v[1].y));
            (
                ceil_px(lx).max(sc[0]),
                (ceil_px(hx) - 1).min(sc[1]),
                ceil_px(ly).max(sc[2]),
                (ceil_px(hy) - 1).min(sc[3]),
            )
        }
        _ => {
            let e = |a: usize, b: usize, c: usize| {
                (v[b].x as i64 - v[a].x as i64) * (v[c].y as i64 - v[a].y as i64)
                    - (v[b].y as i64 - v[a].y as i64) * (v[c].x as i64 - v[a].x as i64)
            };
            if e(0, 1, 2) == 0 {
                return Err(Skip::Empty);
            }
            let xs = v.iter().map(|p| p.x);
            let ys = v.iter().map(|p| p.y);
            (
                ceil_px(xs.clone().min().unwrap()).max(sc[0]),
                (ceil_px(xs.max().unwrap()) - 1).min(sc[1]),
                ceil_px(ys.clone().min().unwrap()).max(sc[2]),
                (ceil_px(ys.max().unwrap()) - 1).min(sc[3]),
            )
        }
    };
    // plot() also drops negative coordinates.
    let (x0, y0) = (x0.max(0), y0.max(0));
    if x1 < x0 || y1 < y0 {
        return Err(Skip::Empty);
    }
    w[W_ORIGIN] = x0 as u32;
    w[W_ORIGIN + 1] = y0 as u32;
    let (width, height) = ((x1 - x0 + 1) as u32, (y1 - y0 + 1) as u32);
    w[W_EXTENT] = width;
    w[W_EXTENT + 1] = height;
    Ok(Packed {
        words: w,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pc_port_gpu_ps2::Vertex;

    fn call(prim: u8) -> DrawCall {
        DrawCall {
            prim,
            attrs: 0,
            verts: [Vertex::default(); 3],
            frame: 10 << 16, // PSMCT32, base 0, width 640
            scissor: 639 << 16 | 447 << 48,
            tex0: 0,
            tex1: 0,
            clamp: 0,
            alpha: 0,
            test: 0,
            zbuf: 0,
            texa: 0,
        }
    }

    fn vx(x: i32, y: i32) -> Vertex {
        Vertex {
            x: x * 16,
            y: y * 16,
            ..Vertex::default()
        }
    }

    #[test]
    fn sprite_rectangle_is_clipped_like_the_reference() {
        let mut c = call(6);
        c.verts[0] = vx(-5, 2);
        c.verts[1] = vx(10, 7);
        let p = pack(&c).unwrap();
        // Pixels 0..9 × 2..6 (right/bottom edges excluded, scissor at 0).
        assert_eq!((p.words[W_ORIGIN], p.words[W_ORIGIN + 1]), (0, 2));
        assert_eq!((p.width, p.height), (10, 5));
        assert_eq!(p.words[W_FLAGS], KIND_SPRITE);
        assert_eq!(p.words[W_FBW], 10);
    }

    #[test]
    fn unsupported_calls_are_skipped() {
        let mut c = call(7);
        assert_eq!(pack(&c), Err(Skip::Reserved));
        c.prim = 3; // degenerate triangle (all vertices at 0)
        assert_eq!(pack(&c), Err(Skip::Empty));
        c.frame |= 0x3F << 24;
        assert_eq!(pack(&c), Err(Skip::FrameFormat(0x3F)));
        c.frame = 10 << 16;
        c.attrs = 1 << 4;
        c.tex0 = 0x15 << 20; // no such format
        c.verts = [vx(0, 0), vx(4, 0), vx(0, 4)];
        assert_eq!(pack(&c), Err(Skip::TextureFormat(0x15)));
    }

    #[test]
    fn texture_fields_are_decoded() {
        let mut c = call(6);
        c.verts[1] = vx(8, 8);
        c.attrs = 1 << 4 | 1 << 8; // TME, FST
        c.tex0 = 5 | 3 << 14 | 2 << 20 | 6 << 26 | 7 << 30 | 1 << 34 | 2 << 35;
        c.tex1 = 1 | 1 << 5 | 4 << 6 | 2 << 19 | 0xFF0 << 32; // K = -16
        c.clamp = 3 | 2 << 2 | 0x3FF << 4 | 1 << 14 | 2 << 24 | 3 << 34;
        c.texa = 0x40 | 1 << 15 | 0x80 << 32;
        let w = pack(&c).unwrap().words;
        assert_eq!(
            w[W_FLAGS],
            KIND_SPRITE | F_TEX | F_FST | F_TCC | F_LCM | F_MMAG
        );
        assert_eq!(
            [w[W_TPSM], w[W_TBASE], w[W_TBW], w[W_TW], w[W_TH], w[W_TFX]],
            [2, 320, 3, 64, 128, 2]
        );
        assert_eq!(w[W_WRAP..W_WRAP + 6], [3, 2, 0x3FF, 1, 2, 3]);
        assert_eq!([w[W_TA0], w[W_TA1], w[W_AEM]], [0x40, 0x80, 1]);
        assert_eq!([w[W_MMIN], w[W_L]], [4, 2]);
        assert_eq!(w[W_K] as i32, -16);
    }

    fn vz(x: i32, y: i32, z: u32) -> Vertex {
        Vertex { z, ..vx(x, y) }
    }

    #[test]
    fn blend_fields_are_decoded_only_with_abe() {
        let mut c = call(6);
        c.verts[1] = vx(8, 8);
        // A=src(0) B=dst(1) C=FIX(2) D=dst(1), FIX 0x40.
        c.alpha = 1 << 2 | 2 << 4 | 1 << 6 | 0x40 << 32;
        let w = pack(&c).unwrap().words;
        assert_eq!(w[W_FLAGS] & F_ABE, 0, "PRIM.ABE off");
        c.attrs = 1 << 6;
        let w = pack(&c).unwrap().words;
        assert_eq!(w[W_FLAGS], KIND_SPRITE | F_ABE);
        assert_eq!(w[W_ALPHA], 0x64); // 1<<2 | 2<<4 | 1<<6 = 4 + 32 + 64 = 100
        assert_eq!(w[W_FIX], 0x40);
    }

    #[test]
    fn alpha_test_bits_are_passed_raw() {
        let mut c = call(6);
        c.verts[1] = vx(8, 8);
        // ATE, ATST 5 (>=), AREF 0x80, AFAIL 3, ZTE off.
        c.test = 1 | 5 << 1 | 0x80 << 4 | 3 << 12;
        let w = pack(&c).unwrap().words;
        assert_eq!(w[W_FLAGS], KIND_SPRITE | F_ATE);
        assert_eq!(w[W_TEST], 1 | 5 << 1 | 0x80 << 4 | 3 << 12);
        // ATE off but the other bits set: flag clear, bits still raw.
        c.test = 5 << 1 | 0x80 << 4;
        let w = pack(&c).unwrap().words;
        assert_eq!(w[W_FLAGS] & F_ATE, 0);
        assert_eq!(w[W_TEST], 5 << 1 | 0x80 << 4);
        // ZTE/ZTST (bits 16..18) are part of the raw word too.
        c.test = 1 << 16 | 3 << 17;
        assert_eq!(pack(&c).unwrap().words[W_TEST], 1 << 16 | 3 << 17);
    }

    #[test]
    fn depth_test_needs_a_known_z_format() {
        let mut c = call(6);
        c.verts[1] = vx(8, 8);
        c.test = 1 << 16 | 2 << 17;
        // ZBP 7, PSM field 1 -> PSMZ24 (0x31); ZMSK 0.
        c.zbuf = 7 | 1 << 24;
        let w = pack(&c).unwrap().words;
        assert_eq!(w[W_FLAGS], KIND_SPRITE | F_ZTE | F_ZWRITE);
        assert_eq!([w[W_ZPSM], w[W_ZBASE]], [0x31, 7 * 2048]);
        // Z16S: field 0xA -> 0x3A.
        c.zbuf = 0xA << 24;
        assert_eq!(pack(&c).unwrap().words[W_ZPSM], 0x3A);
        // ZMSK = 1: tested but not written.
        c.zbuf = 1 << 24 | 1 << 32;
        let w = pack(&c).unwrap().words;
        assert_eq!(w[W_FLAGS], KIND_SPRITE | F_ZTE);
        // Unknown Z format (field 4 -> 0x34): no F_ZTE (drawn untested), but
        // the test bits are still packed and the call is not skipped.
        c.zbuf = 4 << 24;
        let w = pack(&c).unwrap().words;
        assert_eq!(w[W_FLAGS], KIND_SPRITE);
        assert_eq!(w[W_TEST], 1 << 16 | 2 << 17);
        // ZTE off: no F_ZTE even with a good format.
        c.zbuf = 24;
        c.test = 0;
        assert_eq!(pack(&c).unwrap().words[W_FLAGS], KIND_SPRITE);
    }

    #[test]
    fn vertex_z_goes_to_its_own_words() {
        let mut c = call(3);
        c.verts = [vz(0, 0, 0x11), vz(8, 0, 0xFFFF_FFFF), vz(0, 8, 0x0123_4567)];
        let w = pack(&c).unwrap().words;
        assert_eq!(w[W_Z..W_Z + 3], [0x11, 0xFFFF_FFFF, 0x0123_4567]);
    }

    #[test]
    fn clut_fields_and_uses_clut() {
        let mut c = call(6);
        c.verts[1] = vx(8, 8);
        c.attrs = 1 << 4;
        // PSMT8, CPSM 2 (CT16), CSA 21, CLD 1.
        c.tex0 = 0x13 << 20 | 2 << 51 | 21 << 56 | 1 << 61;
        let mut w = pack(&c).unwrap().words;
        assert_eq!([w[W_CPSM], w[W_CSA]], [2, 21]);
        assert!(uses_clut(&w));
        assert_eq!(w[W_CLUT], 0);
        set_clut(&mut w, 9);
        assert_eq!(w[W_CLUT], 9);
        // PSMT4 too; CT32 does not.
        c.tex0 = 0x14 << 20;
        assert!(uses_clut(&pack(&c).unwrap().words));
        c.tex0 = 0;
        assert!(!uses_clut(&pack(&c).unwrap().words));
        // Untextured primitive with an indexed TEX0 does not use the CLUT.
        c.attrs = 0;
        c.tex0 = 0x13 << 20;
        assert!(!uses_clut(&pack(&c).unwrap().words));
    }

    #[test]
    fn indexed_and_z_format_textures_are_packed() {
        let mut c = call(6);
        c.verts[1] = vx(8, 8);
        c.attrs = 1 << 4;
        for psm in [
            0x13u64, 0x14, 0x1B, 0x24, 0x2C, 0x30, 0x31, 0x32, 0x3A, 0x0A,
        ] {
            c.tex0 = psm << 20;
            let p = pack(&c).unwrap_or_else(|e| panic!("psm {psm:#x}: {e:?}"));
            assert_eq!(p.words[W_TPSM], psm as u32);
        }
        c.tex0 = 0x3F << 20;
        assert_eq!(pack(&c), Err(Skip::TextureFormat(0x3F)));
    }

    #[test]
    fn unknown_frame_format_is_skipped() {
        let mut c = call(6);
        c.verts[1] = vx(8, 8);
        c.frame = 10 << 16 | 0x3F << 24;
        assert_eq!(pack(&c), Err(Skip::FrameFormat(0x3F)));
        // A Z format as frame format has a layout: packed.
        c.frame = 10 << 16 | 0x31 << 24;
        assert!(pack(&c).is_ok());
    }

    #[test]
    fn image_patches_equal_image_pixels() {
        // Applying the triples on the CPU must equal `xfer::image_pixels`
        // for every format (incl. 4/8/16/24-bit fields sharing words),
        // partial transfers (`first` > 0) and rectangles that wrap.
        let mut seed = 0x1234_5678_9ABC_DEF1u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let formats = [
            0x00u64, 0x01, 0x02, 0x0A, 0x13, 0x14, 0x1B, 0x24, 0x2C, 0x30, 0x31, 0x32, 0x3A,
        ];
        for case in 0..200 {
            let psm = formats[case % formats.len()];
            let blt = (next() % 0x400) << 32 | (1 + next() % 8) << 48 | psm << 56;
            let pos = (next() % 2048) << 32 | (next() % 2048) << 48;
            let (w, h) = (1 + next() % 40, 1 + next() % 40);
            let rr = w | h << 32;
            let first = next() % (w * h);
            let px: Vec<u32> = (0..next() % 2000).map(|_| next() as u32).collect();
            let mut a: Vec<u32> = (0..mem::VRAM_WORDS)
                .map(|i| (i as u32).wrapping_mul(0x9E37_79B9))
                .collect();
            let mut b = a.clone();
            let end = pc_port_gpu_ps2::xfer::image_pixels(&mut a, blt, pos, rr, first, &px);
            let mut t = Vec::new();
            let (n, end2) = image_patch(blt, pos, rr, first, &px, &mut t);
            assert_eq!(end, end2);
            assert_eq!(n * 3, t.len());
            let mut words = std::collections::HashSet::new();
            for c in t.chunks(3) {
                assert!(words.insert(c[0]), "duplicate word in one patch");
                let (wd, m, v) = (c[0] as usize, c[1], c[2]);
                b[wd] = (b[wd] & !m) | (v & m);
            }
            assert!(a == b, "case {case} psm {psm:#x}");
        }
    }
}
