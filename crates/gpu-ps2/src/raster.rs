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

use crate::{bits, mem, reg, Gs, Vertex};

struct Target {
    psm: u8,
    base: u32,
    bw: u32,
    mask: u32,
    sc: (i32, i32, i32, i32), // x0, x1, y0, y1 inclusive
    /// ALPHA register when blending is on (PRIM.ABE).
    alpha: Option<u64>,
    tex: Option<Tex>,
    depth: Option<Depth>,
    /// Alpha test (TEST.ATE): ATST, AREF, AFAIL.
    atest: Option<(u64, u8, u64)>,
}

/// Depth buffer and test (TEST.ZTE, ZBUF), D46.
#[derive(Clone, Copy)]
struct Depth {
    psm: u8,
    base: u32,
    bw: u32,
    ztst: u64,
    write: bool,
}

/// Texture state of one primitive (TEX0, CLAMP, TEXA, PRIM.FST).
#[derive(Clone, Copy)]
struct Tex {
    psm: u8,
    base: u32,
    bw: u32,
    w: i32,
    h: i32,
    tcc: bool,
    tfx: u8,
    clamp: u64,
    texa: u64,
    fst: bool,
    /// CLUT entry format and offset (CSA) for indexed textures (D47).
    cpsm: u8,
    csa: usize,
    /// TEX1 fields: LCM, MMAG (linear), MMIN (0..5), L, K (signed, 1/16).
    lcm: bool,
    mmag: bool,
    mmin: u8,
    l: u32,
    k: i32,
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
    let alpha = (bits(attrs, 6, 1) == 1).then(|| gs.regs[reg::ALPHA_1 as usize + ctxt]);
    let tex = if bits(attrs, 4, 1) == 1 {
        let t0 = gs.regs[reg::TEX0_1 as usize + ctxt];
        let tpsm = bits(t0, 20, 6) as u8;
        if mem::bpp(tpsm).is_some() {
            let t1 = gs.regs[reg::TEX1_1 as usize + ctxt];
            let mmin = bits(t1, 6, 3) as u8;
            if bits(t1, 2, 3) > 0 && mmin >= 2 {
                gs.unsupported.mipmapped_prims += 1;
            }
            Some(Tex {
                lcm: bits(t1, 0, 1) == 1,
                mmag: bits(t1, 5, 1) == 1,
                mmin,
                l: bits(t1, 19, 2) as u32,
                k: ((bits(t1, 32, 12) as i32) << 20) >> 20,
                psm: tpsm,
                base: bits(t0, 0, 14) as u32 * 64,
                bw: bits(t0, 14, 6) as u32,
                w: 1 << bits(t0, 26, 4).min(10),
                h: 1 << bits(t0, 30, 4).min(10),
                tcc: bits(t0, 34, 1) == 1,
                tfx: bits(t0, 35, 2) as u8,
                clamp: gs.regs[reg::CLAMP_1 as usize + ctxt],
                texa: gs.regs[reg::TEXA as usize],
                fst: bits(attrs, 8, 1) == 1,
                cpsm: bits(t0, 51, 4) as u8,
                csa: bits(t0, 56, 5) as usize,
            })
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
                psm: zpsm,
                base: bits(zb, 0, 9) as u32 * 2048,
                bw: bits(f, 16, 6) as u32, // the Z buffer has the frame's width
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
        psm,
        base: bits(f, 0, 9) as u32 * 2048,
        bw: bits(f, 16, 6) as u32,
        mask: (f >> 32) as u32,
        sc: (
            bits(s, 0, 11) as i32,
            bits(s, 16, 11) as i32,
            bits(s, 32, 11) as i32,
            bits(s, 48, 11) as i32,
        ),
    }
}

fn plot(gs: &mut Gs, t: &Target, x: i32, y: i32, c: [u8; 4], z: u32) {
    if x < t.sc.0 || x > t.sc.1 || y < t.sc.2 || y > t.sc.3 || x < 0 || y < 0 {
        return;
    }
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
        let Some(za) = mem::locate(d.psm, d.base, d.bw, x as u32, y as u32) else {
            return;
        };
        let max = za.mask();
        let (z, old) = (z.min(max), mem::read(&gs.vram, za));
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
            mem::write(&mut gs.vram, za, z, 0);
        }
    }
    if !write_fb {
        return;
    }
    if let Some(l) = mem::locate(t.psm, t.base, t.bw, x as u32, y as u32) {
        let old = mem::read(&gs.vram, l);
        let c16 = l.bits == 16;
        let c = match t.alpha {
            // A 16-bit destination's alpha is 0x80 when its A bit is set.
            Some(al) if c16 => blend(al, c, mem::expand16(old, 0x80 << 32)),
            Some(al) => blend(al, c, old.to_le_bytes()),
            None => c,
        };
        if c16 {
            mem::write(&mut gs.vram, l, mem::pack16(c), mem::mask16(mask));
        } else {
            mem::write(&mut gs.vram, l, u32::from_le_bytes(c), mask);
        }
    }
}

/// `((A - B) * C >> 7) + D` per colour channel, clamped to 0..=255; the
/// source alpha is kept. A/B/D: 0 = source, 1 = destination, 2 = 0;
/// C: 0 = source alpha, 1 = destination alpha, 2 = FIX.
fn blend(al: u64, cs: [u8; 4], cd: [u8; 4]) -> [u8; 4] {
    let col = |sel: u64, i: usize| match sel {
        0 => cs[i] as i32,
        1 => cd[i] as i32,
        _ => 0,
    };
    let c = match bits(al, 4, 2) {
        0 => cs[3] as i32,
        1 => cd[3] as i32,
        _ => bits(al, 32, 8) as i32,
    };
    let mut out = cs;
    for (i, o) in out.iter_mut().enumerate().take(3) {
        let v =
            (((col(bits(al, 0, 2), i) - col(bits(al, 2, 2), i)) * c) >> 7) + col(bits(al, 6, 2), i);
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
        0 => c.rem_euclid(size),
        1 => c.clamp(0, size - 1),
        2 => c.max(lo).min(hi),
        _ => (c & lo) | hi,
    }
}

/// Texel colour at (u, v) in texels, after wrapping. PSMCT24 and 16-bit
/// alpha come from TEXA; indexed formats go through the CLUT (D47).
fn texel(gs: &Gs, t: &Tex, u: i32, v: i32) -> [u8; 4] {
    let cl = t.clamp;
    let u = wrap(
        bits(cl, 0, 2),
        u,
        t.w,
        bits(cl, 4, 10) as i32,
        bits(cl, 14, 10) as i32,
    );
    let v = wrap(
        bits(cl, 2, 2),
        v,
        t.h,
        bits(cl, 24, 10) as i32,
        bits(cl, 34, 10) as i32,
    );
    let l = mem::locate(t.psm, t.base, t.bw, u as u32 & 0x7FF, v as u32 & 0x7FF);
    let raw = l.map_or(0, |l| mem::read(&gs.vram, l));
    let (raw, fmt) = if mem::indexed(t.psm) {
        let i = if l.is_some_and(|l| l.bits == 4) {
            t.csa * 16 + raw as usize
        } else {
            raw as usize
        };
        (gs.clut[i & 511], t.cpsm)
    } else {
        (raw, t.psm)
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
fn shade(gs: &Gs, t: &Target, c: [f64; 3], f: [u8; 4]) -> [u8; 4] {
    let Some(tx) = &t.tex else { return f };
    let (u, v) = if tx.fst {
        (c[0] / 16.0, c[1] / 16.0)
    } else if c[2] != 0.0 {
        (c[0] / c[2] * tx.w as f64, c[1] / c[2] * tx.h as f64)
    } else {
        (0.0, 0.0)
    };
    let q = if tx.fst { 1.0 } else { c[2].abs() };
    let tc = if linear(tx, q) {
        bilinear(gs, tx, u, v)
    } else {
        texel(gs, tx, u.floor() as i32, v.floor() as i32)
    };
    tfx(tx, tc, f)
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
fn bilinear(gs: &Gs, tx: &Tex, u: f64, v: f64) -> [u8; 4] {
    let fix = |c: f64| (c * 16.0).floor() as i32 - 8;
    let (uu, vv) = (fix(u), fix(v));
    let (u0, v0) = (uu >> 4, vv >> 4);
    let (fu, fv) = ((uu & 15) as u32, (vv & 15) as u32);
    let t = [
        texel(gs, tx, u0, v0),
        texel(gs, tx, u0 + 1, v0),
        texel(gs, tx, u0, v0 + 1),
        texel(gs, tx, u0 + 1, v0 + 1),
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

pub fn sprite(gs: &mut Gs, ctxt: usize, a: Vertex, b: Vertex) {
    let t = target(gs, ctxt);
    let (x0, x1) = (a.x.min(b.x), a.x.max(b.x));
    let (y0, y1) = (a.y.min(b.y), a.y.max(b.y));
    // Clip to the scissor before looping (sprites can be huge).
    let (px0, px1) = (ceil_px(x0).max(t.sc.0), (ceil_px(x1) - 1).min(t.sc.1));
    let (py0, py1) = (ceil_px(y0).max(t.sc.2), (ceil_px(y1) - 1).min(t.sc.3));
    // Texture coordinates run linearly from vertex a to vertex b.
    let (ca, cb) = (coords(&t, &a), coords(&t, &b));
    let at = |p: i32, p0: i32, p1: i32, i: usize, sw: bool| {
        let (c0, c1) = if sw { (cb[i], ca[i]) } else { (ca[i], cb[i]) };
        if p1 == p0 {
            c0
        } else {
            c0 + (c1 - c0) * (16 * p - p0) as f64 / (p1 - p0) as f64
        }
    };
    let (swx, swy) = (a.x > b.x, a.y > b.y);
    for y in py0..=py1 {
        for x in px0..=px1 {
            let c = if t.tex.is_some() {
                let cv = at(y, y0, y1, 1, swy);
                let cu = at(x, x0, x1, 0, swx);
                let q = if swx { [cb[2], ca[2]] } else { [ca[2], cb[2]] };
                [cu, cv, q[0]]
            } else {
                [0.0; 3]
            };
            let px = shade(gs, &t, c, b.rgba);
            plot(gs, &t, x, y, px, b.z);
        }
    }
}

pub fn point(gs: &mut Gs, ctxt: usize, a: Vertex) {
    let t = target(gs, ctxt);
    plot(gs, &t, (a.x + 8) >> 4, (a.y + 8) >> 4, a.rgba, a.z);
}

fn lerp(c0: [u8; 4], c1: [u8; 4], num: i64, den: i64) -> [u8; 4] {
    if den == 0 {
        return c1;
    }
    std::array::from_fn(|i| (c0[i] as i64 + (c1[i] as i64 - c0[i] as i64) * num / den) as u8)
}

pub fn line(gs: &mut Gs, ctxt: usize, a: Vertex, b: Vertex, gouraud: bool) {
    let t = target(gs, ctxt);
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
        plot(gs, &t, x, y, c, z);
    }
}

pub fn triangle(gs: &mut Gs, ctxt: usize, v: [Vertex; 3], gouraud: bool) {
    let t = target(gs, ctxt);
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
    let cs: [[f64; 3]; 3] = std::array::from_fn(|k| coords(&t, &v[k]));
    for py in miny..=maxy {
        for px in minx..=maxx {
            let (sx, sy) = (16 * px as i64, 16 * py as i64);
            let w: [i64; 3] = std::array::from_fn(|k| e(edges[k].0, edges[k].1, sx, sy));
            let inside = (0..3).all(|k| w[k] > 0 || (w[k] == 0 && incl(edges[k].0, edges[k].1)));
            if !inside {
                continue;
            }
            let c = if gouraud {
                std::array::from_fn(|i| {
                    let s: i64 = (0..3).map(|k| w[k] * v[k].rgba[i] as i64).sum();
                    (s / area).clamp(0, 255) as u8
                })
            } else {
                flat
            };
            // Edge weight k belongs to the vertex opposite edge k.
            let tcs = if t.tex.is_some() {
                std::array::from_fn(|i| {
                    (0..3).map(|k| w[k] as f64 * cs[k][i]).sum::<f64>() / area as f64
                })
            } else {
                [0.0; 3]
            };
            let c = shade(gs, &t, tcs, c);
            let z = ((0..3).map(|k| w[k] as i128 * v[k].z as i128).sum::<i128>() / area as i128)
                .clamp(0, u32::MAX as i128) as u32;
            plot(gs, &t, px, py, c, z);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn region_clamp_with_min_above_max_gives_max_instead_of_panicking() {
        // Guest-controlled CLAMP fields (D70): MINU > MAXU must not panic.
        assert_eq!(super::wrap(2, 5, 64, 30, 10), 10);
        assert_eq!(super::wrap(2, 40, 64, 30, 10), 10);
        assert_eq!(super::wrap(2, 5, 64, 10, 30), 10);
        assert_eq!(super::wrap(2, 20, 64, 10, 30), 20);
        assert_eq!(super::wrap(2, 40, 64, 10, 30), 30);
    }
}
