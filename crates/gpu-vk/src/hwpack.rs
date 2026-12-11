// SPDX-License-Identifier: GPL-3.0-or-later
//! Draw-call records for the compute rasterizer (DECISIONS D70).
//!
//! [`pack`] turns a recorded GS primitive ([`DrawCall`]) into the fixed
//! [`PRIM_WORDS`]-word record read by `shaders/raster.comp`, with the
//! register fields decoded exactly like `gpu-ps2/src/raster.rs` (`target`),
//! and the dispatch rectangle clipped like the reference's loops. Calls the
//! shader cannot draw yet return [`Skip`]; the caller keeps the software
//! result for them.

use pc_port_gpu_ps2::{mem, DrawCall};

/// Words per primitive record (keep in sync with `raster.comp`).
pub const PRIM_WORDS: usize = 64;

const W_FLAGS: usize = 0;
const W_FPSM: usize = 1;
const W_FBASE: usize = 2;
const W_FBW: usize = 3;
const W_FMASK: usize = 4;
const W_SC: usize = 5;
const W_ORIGIN: usize = 9;
const W_EXTENT: usize = 11;
const W_TPSM: usize = 13;
const W_TBASE: usize = 14;
const W_TBW: usize = 15;
const W_TW: usize = 16;
const W_TH: usize = 17;
const W_TFX: usize = 18;
const W_WRAP: usize = 19;
const W_TA0: usize = 25;
const W_TA1: usize = 26;
const W_AEM: usize = 27;
const W_MMIN: usize = 28;
const W_L: usize = 29;
const W_K: usize = 30;
const W_VERT: usize = 32;

const KIND_POINT: u32 = 0;
const KIND_SPRITE: u32 = 1;
const KIND_TRIANGLE: u32 = 2;
const F_GOURAUD: u32 = 1 << 4;
const F_TEX: u32 = 1 << 5;
const F_FST: u32 = 1 << 6;
const F_TCC: u32 = 1 << 7;
const F_LCM: u32 = 1 << 8;
const F_MMAG: u32 = 1 << 9;

/// Why a draw call is not drawn by the compute rasterizer (yet).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Skip {
    /// Lines (and the reserved PRIM type 7).
    Line,
    /// PRIM.ABE (SCHEDULE 11).
    AlphaBlend,
    /// TEST.ZTE or TEST.ATE (SCHEDULE 11).
    DepthOrAlphaTest,
    /// Frame format other than PSMCT32/24/16/16S.
    FrameFormat(u8),
    /// Texture format other than PSMCT32/24/16/16S (indexed: SCHEDULE 11).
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

fn color_format(psm: u8) -> bool {
    matches!(
        psm,
        mem::PSMCT32 | mem::PSMCT24 | mem::PSMCT16 | mem::PSMCT16S
    )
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
        _ => return Err(Skip::Line),
    };
    if bits(a, 6, 1) == 1 {
        return Err(Skip::AlphaBlend);
    }
    if bits(call.test, 16, 1) == 1 || bits(call.test, 0, 1) == 1 {
        return Err(Skip::DepthOrAlphaTest);
    }
    let fpsm = bits(call.frame, 24, 6) as u8;
    if !color_format(fpsm) {
        return Err(Skip::FrameFormat(fpsm));
    }
    let mut w = [0u32; PRIM_WORDS];
    let mut flags = kind;
    if bits(a, 3, 1) == 1 {
        flags |= F_GOURAUD;
    }
    // Textures on points are not sampled by the reference (D45).
    let tex = bits(a, 4, 1) == 1 && kind != KIND_POINT;
    if tex {
        let t0 = call.tex0;
        let tpsm = bits(t0, 20, 6) as u8;
        if !color_format(tpsm) {
            return Err(Skip::TextureFormat(tpsm));
        }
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
    }
    // Dispatch rectangle: the reference's loop bounds (scissor-clipped).
    let v = &call.verts;
    let (x0, x1, y0, y1) = match kind {
        KIND_POINT => {
            let (x, y) = ((v[0].x + 8) >> 4, (v[0].y + 8) >> 4);
            (x, x, y, y)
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
        let mut c = call(1);
        assert_eq!(pack(&c), Err(Skip::Line));
        c.prim = 3; // degenerate triangle (all vertices at 0)
        assert_eq!(pack(&c), Err(Skip::Empty));
        c.attrs = 1 << 6;
        assert_eq!(pack(&c), Err(Skip::AlphaBlend));
        c.attrs = 0;
        c.test = 1 << 16;
        assert_eq!(pack(&c), Err(Skip::DepthOrAlphaTest));
        c.test = 0;
        c.frame |= 0x30 << 24;
        assert_eq!(pack(&c), Err(Skip::FrameFormat(0x30)));
        c.frame = 10 << 16;
        c.attrs = 1 << 4;
        c.tex0 = 0x13 << 20; // PSMT8
        c.verts = [vx(0, 0), vx(4, 0), vx(0, 4)];
        assert_eq!(pack(&c), Err(Skip::TextureFormat(0x13)));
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
}
