// SPDX-License-Identifier: GPL-3.0-or-later
//
// Derived from AMD FidelityFX Super Resolution 1.0 (`ffx-fsr/ffx_fsr1.h` and the
// approximations in `ffx-fsr/ffx_a.h`), https://github.com/GPUOpen-Effects/FidelityFX-FSR,
// commit a21ffb8f6c13233ba336352bdff293894c706575.
// Copyright (c) 2021 Advanced Micro Devices, Inc. All rights reserved.
// Licensed under the MIT License (the original permission notice is reproduced in
// CREDITS.md). Adapted to Rust: 32-bit float path only, direct texel fetches with
// clamp-to-edge instead of textureGather, deterministic RCAS limits (DECISIONS D81).
//! CPU reference of FSR 1 (EASU upscaling + RCAS sharpening), DECISIONS D81.
//!
//! This is the oracle for the Vulkan compute shaders `shaders/fsr_easu.comp`
//! and `shaders/fsr_rcas.comp`: both follow these functions operation by
//! operation, and the tests compare them within ±2 per channel (GPU float
//! contraction and unorm conversion differ in the last bit).
//!
//! Colours are RGBA8 frames (alpha ignored on input, 255 on output), read as
//! `byte / 255` in display (gamma) space, as FSR 1 expects. Every texel read
//! clamps its coordinates to the image (clamp-to-edge). EASU's output is
//! quantised to RGBA8 before RCAS, exactly like the GPU's intermediate image.

/// `ffx_a.h` `APrxLoRcpF1`: low-precision 1/a by integer bit trick.
pub fn prx_lo_rcp(a: f32) -> f32 {
    f32::from_bits(0x7ef0_7ebb_u32.wrapping_sub(a.to_bits()))
}

/// `ffx_a.h` `APrxMedRcpF1`: 1/a, bit trick + one Newton-Raphson step.
pub fn prx_med_rcp(a: f32) -> f32 {
    let b = f32::from_bits(0x7ef1_9fff_u32.wrapping_sub(a.to_bits()));
    b * (-b * a + 2.0)
}

/// `ffx_a.h` `APrxLoRsqF1`: low-precision 1/sqrt(a) by bit trick.
pub fn prx_lo_rsq(a: f32) -> f32 {
    f32::from_bits(0x5f34_7d74_u32.wrapping_sub(a.to_bits() >> 1))
}

fn sat(a: f32) -> f32 {
    a.clamp(0.0, 1.0)
}

/// Texel (x, y) of an RGBA8 image as RGB in 0..1, coordinates clamped.
fn texel(src: &[u8], w: u32, h: u32, x: i64, y: i64) -> [f32; 3] {
    let x = x.clamp(0, w as i64 - 1) as usize;
    let y = y.clamp(0, h as i64 - 1) as usize;
    let i = (y * w as usize + x) * 4;
    [
        src[i] as f32 / 255.0,
        src[i + 1] as f32 / 255.0,
        src[i + 2] as f32 / 255.0,
    ]
}

/// Converts a 0..1 channel to a byte (round to nearest, as unorm stores do).
pub fn to_byte(c: f32) -> u8 {
    (sat(c) * 255.0 + 0.5) as u8
}

/// EASU constants (`FsrEasuCon` con0 = scale.xy, offset.xy) for a whole
/// `in_w`×`in_h` frame stretched to `out_w`×`out_h`: the input position of
/// output pixel `ip`, in texel-centre units, is `ip * scale + offset`.
pub fn easu_con(in_w: u32, in_h: u32, out_w: u32, out_h: u32) -> [f32; 4] {
    let sx = in_w as f32 * (1.0 / out_w as f32);
    let sy = in_h as f32 * (1.0 / out_h as f32);
    [
        sx,
        sy,
        0.5 * in_w as f32 * (1.0 / out_w as f32) - 0.5,
        0.5 * in_h as f32 * (1.0 / out_h as f32) - 0.5,
    ]
}

/// Luma times 2 (`b * 0.5 + (r * 0.5 + g)`), FSR's cheap luma.
fn luma2(c: [f32; 3]) -> f32 {
    c[2] * 0.5 + (c[0] * 0.5 + c[1])
}

/// `FsrEasuSetF`: accumulates direction and edge length of one of the four
/// bilinear corners (weight `w`) from the cross `a` (up), `b` (left),
/// `c` (centre), `d` (right), `e` (down).
fn easu_set(dir: &mut [f32; 2], len: &mut f32, w: f32, l: [f32; 5]) {
    let [la, lb, lc, ld, le] = l;
    let dc = ld - lc;
    let cb = lc - lb;
    let mut len_x = dc.abs().max(cb.abs());
    len_x = prx_lo_rcp(len_x);
    let dir_x = ld - lb;
    dir[0] += dir_x * w;
    len_x = sat(dir_x.abs() * len_x);
    len_x *= len_x;
    *len += len_x * w;
    let ec = le - lc;
    let ca = lc - la;
    let mut len_y = ec.abs().max(ca.abs());
    len_y = prx_lo_rcp(len_y);
    let dir_y = le - la;
    dir[1] += dir_y * w;
    len_y = sat(dir_y.abs() * len_y);
    len_y *= len_y;
    *len += len_y * w;
}

/// `FsrEasuTapF`: adds tap colour `c` at offset `off` with the
/// direction-stretched approximate Lanczos weight.
#[allow(clippy::too_many_arguments)]
fn easu_tap(
    ac: &mut [f32; 3],
    aw: &mut f32,
    off: [f32; 2],
    dir: [f32; 2],
    len: [f32; 2],
    lob: f32,
    clp: f32,
    c: [f32; 3],
) {
    let vx = (off[0] * dir[0] + off[1] * dir[1]) * len[0];
    let vy = (off[0] * -dir[1] + off[1] * dir[0]) * len[1];
    let mut d2 = vx * vx + vy * vy;
    d2 = d2.min(clp);
    let mut wb = (2.0 / 5.0) * d2 + -1.0;
    let mut wa = lob * d2 + -1.0;
    wb *= wb;
    wa *= wa;
    wb = (25.0 / 16.0) * wb + -(25.0 / 16.0 - 1.0);
    let w = wb * wa;
    for k in 0..3 {
        ac[k] += c[k] * w;
    }
    *aw += w;
}

/// The 12 taps of EASU around the 2×2 quad f g / j k, as offsets from the
/// quad's top-left texel `f`:
/// ```text
///       b c
///     e f g h
///     i j k l
///       n o
/// ```
pub const EASU_TAPS: [(i64, i64); 12] = [
    (0, -1), // b
    (1, -1), // c
    (-1, 0), // e
    (0, 0),  // f
    (1, 0),  // g
    (2, 0),  // h
    (-1, 1), // i
    (0, 1),  // j
    (1, 1),  // k
    (2, 1),  // l
    (0, 2),  // n
    (1, 2),  // o
];
const B: usize = 0;
const C: usize = 1;
const E: usize = 2;
const F: usize = 3;
const G: usize = 4;
const H: usize = 5;
const I: usize = 6;
const J: usize = 7;
const K: usize = 8;
const L: usize = 9;
const N: usize = 10;
const O: usize = 11;

/// `FsrEasuF` for output pixel (`ox`, `oy`): RGB in 0..1.
pub fn easu_pixel(src: &[u8], w: u32, h: u32, con: [f32; 4], ox: u32, oy: u32) -> [f32; 3] {
    let ppx = ox as f32 * con[0] + con[2];
    let ppy = oy as f32 * con[1] + con[3];
    let (fx, fy) = (ppx.floor(), ppy.floor());
    let pp = [ppx - fx, ppy - fy];
    let (fx, fy) = (fx as i64, fy as i64);
    let t: [[f32; 3]; 12] = EASU_TAPS.map(|(dx, dy)| texel(src, w, h, fx + dx, fy + dy));
    let l: [f32; 12] = t.map(luma2);

    let mut dir = [0.0f32; 2];
    let mut len = 0.0f32;
    // Bilinear weights of the four corners f, g, j, k.
    let ws = (1.0 - pp[0]) * (1.0 - pp[1]);
    let wt = pp[0] * (1.0 - pp[1]);
    let wu = (1.0 - pp[0]) * pp[1];
    let wv = pp[0] * pp[1];
    easu_set(&mut dir, &mut len, ws, [l[B], l[E], l[F], l[G], l[J]]);
    easu_set(&mut dir, &mut len, wt, [l[C], l[F], l[G], l[H], l[K]]);
    easu_set(&mut dir, &mut len, wu, [l[F], l[I], l[J], l[K], l[N]]);
    easu_set(&mut dir, &mut len, wv, [l[G], l[J], l[K], l[L], l[O]]);

    let dir_r0 = dir[0] * dir[0] + dir[1] * dir[1];
    let zro = dir_r0 < 1.0 / 32768.0;
    let dir_r = if zro { 1.0 } else { prx_lo_rsq(dir_r0) };
    if zro {
        dir[0] = 1.0;
    }
    dir = [dir[0] * dir_r, dir[1] * dir_r];
    len *= 0.5;
    len *= len;
    let stretch = (dir[0] * dir[0] + dir[1] * dir[1]) * prx_lo_rcp(dir[0].abs().max(dir[1].abs()));
    let len2 = [1.0 + (stretch - 1.0) * len, 1.0 + -0.5 * len];
    let lob = 0.5 + ((1.0 / 4.0 - 0.04) - 0.5) * len;
    let clp = prx_lo_rcp(lob);

    // Ring min/max over the inner quad f, g, j, k (deringing clamp).
    let mut min4 = [0.0f32; 3];
    let mut max4 = [0.0f32; 3];
    for k in 0..3 {
        min4[k] = t[F][k].min(t[G][k]).min(t[J][k]).min(t[K][k]);
        max4[k] = t[F][k].max(t[G][k]).max(t[J][k]).max(t[K][k]);
    }

    let mut ac = [0.0f32; 3];
    let mut aw = 0.0f32;
    for (i, &(dx, dy)) in EASU_TAPS.iter().enumerate() {
        let off = [dx as f32 - pp[0], dy as f32 - pp[1]];
        easu_tap(&mut ac, &mut aw, off, dir, len2, lob, clp, t[i]);
    }
    let rcp = 1.0 / aw;
    let mut pix = [0.0f32; 3];
    for k in 0..3 {
        pix[k] = max4[k].min(min4[k].max(ac[k] * rcp));
    }
    pix
}

/// EASU of a whole frame: `src` (`w`×`h` RGBA8) → `out_w`×`out_h` RGBA8
/// (alpha 255).
pub fn easu(src: &[u8], w: u32, h: u32, out_w: u32, out_h: u32) -> Vec<u8> {
    assert_eq!(src.len(), (w * h * 4) as usize, "easu: frame size");
    let con = easu_con(w, h, out_w, out_h);
    let mut out = Vec::with_capacity((out_w * out_h * 4) as usize);
    for oy in 0..out_h {
        for ox in 0..out_w {
            let p = easu_pixel(src, w, h, con, ox, oy);
            out.extend_from_slice(&[to_byte(p[0]), to_byte(p[1]), to_byte(p[2]), 255]);
        }
    }
    out
}

/// Largest negative RCAS lobe (`FSR_RCAS_LIMIT`).
pub const RCAS_LIMIT: f32 = 0.25 - 1.0 / 16.0;

/// `FsrRcasCon`: sharpness in stops (0 = sharpest, each +1 halves the
/// effect) → linear factor `2^-stops`.
pub fn rcas_con(stops: f32) -> f32 {
    (-stops).exp2()
}

/// `FsrRcasF` for pixel (x, y) of an RGBA8 image, `con` from [`rcas_con`].
///
/// Deviation (D81): the two limiter divisions are 0/0 when the ring is all
/// black (`hitMin`) or all white (`hitMax`); the original relies on the
/// GPU's `max` ignoring the NaN. Here such a limiter is skipped explicitly,
/// so CPU and every GPU agree.
pub fn rcas_pixel(src: &[u8], w: u32, h: u32, con: f32, x: u32, y: u32) -> [f32; 3] {
    let (x, y) = (x as i64, y as i64);
    let b = texel(src, w, h, x, y - 1);
    let d = texel(src, w, h, x - 1, y);
    let e = texel(src, w, h, x, y);
    let f = texel(src, w, h, x + 1, y);
    let hh = texel(src, w, h, x, y + 1);
    let mut lobe_max = f32::NEG_INFINITY;
    for k in 0..3 {
        let mn4 = b[k].min(d[k]).min(f[k]).min(hh[k]);
        let mx4 = b[k].max(d[k]).max(f[k]).max(hh[k]);
        // A 0/0 limiter is ignored (D81), as the original's `max` does
        // with NaN on D3D-style hardware.
        let neg_hit_min = if mx4 > 0.0 {
            -(mn4.min(e[k]) * (1.0 / (4.0 * mx4)))
        } else {
            f32::NEG_INFINITY
        };
        let hit_max = if mn4 < 1.0 {
            (1.0 - mx4.max(e[k])) * (1.0 / (4.0 * mn4 + -4.0))
        } else {
            f32::NEG_INFINITY
        };
        lobe_max = lobe_max.max(neg_hit_min.max(hit_max));
    }
    let lobe = (-RCAS_LIMIT).max(lobe_max.min(0.0)) * con;
    let rcp_l = prx_med_rcp(4.0 * lobe + 1.0);
    let mut pix = [0.0f32; 3];
    for k in 0..3 {
        pix[k] = (lobe * b[k] + lobe * d[k] + lobe * hh[k] + lobe * f[k] + e[k]) * rcp_l;
    }
    pix
}

/// RCAS of a whole RGBA8 frame (same size out, alpha 255).
pub fn rcas(src: &[u8], w: u32, h: u32, con: f32) -> Vec<u8> {
    assert_eq!(src.len(), (w * h * 4) as usize, "rcas: frame size");
    let mut out = Vec::with_capacity(src.len());
    for y in 0..h {
        for x in 0..w {
            let p = rcas_pixel(src, w, h, con, x, y);
            out.extend_from_slice(&[to_byte(p[0]), to_byte(p[1]), to_byte(p[2]), 255]);
        }
    }
    out
}

/// Full FSR 1: EASU to `out_w`×`out_h`, then RCAS with `stops` sharpness.
pub fn fsr(src: &[u8], w: u32, h: u32, out_w: u32, out_h: u32, stops: f32) -> Vec<u8> {
    let up = easu(src, w, h, out_w, out_h);
    rcas(&up, out_w, out_h, rcas_con(stops))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(w: u32, h: u32, mut f: impl FnMut(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut v = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let c = f(x, y);
                v.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
        v
    }

    const PINNED_ROW: [u8; 20] = [
        20, 20, 20, 20, 20, 20, 20, 20, 20, 83, 181, 230, 230, 230, 230, 230, 230, 230, 230, 230,
    ];

    fn rng(seed: &mut u64) -> u8 {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (*seed >> 56) as u8
    }

    fn px(v: &[u8], w: u32, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * w + x) * 4) as usize;
        [v[i], v[i + 1], v[i + 2]]
    }

    fn max_diff(a: &[u8], b: &[u8]) -> u8 {
        a.iter()
            .zip(b)
            .map(|(x, y)| x.abs_diff(*y))
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn approximations_are_close() {
        for &a in &[0.01f32, 0.25, 0.5, 1.0, 1.7, 3.0, 100.0] {
            assert!((prx_lo_rcp(a) * a - 1.0).abs() < 0.13, "lo rcp {a}");
            assert!((prx_med_rcp(a) * a - 1.0).abs() < 0.01, "med rcp {a}");
            assert!((prx_lo_rsq(a) * a.sqrt() - 1.0).abs() < 0.07, "lo rsq {a}");
        }
        // Known bit patterns (computed by hand from the magic constants).
        assert_eq!(prx_lo_rcp(1.0).to_bits(), 0x7ef0_7ebb - 0x3f80_0000);
        assert_eq!(prx_lo_rsq(4.0).to_bits(), 0x5f34_7d74 - (0x4080_0000 >> 1));
    }

    #[test]
    fn constants_follow_fsr_easu_con() {
        // 320 → 640: scale 0.5, offset 0.5*0.5 - 0.5 = -0.25.
        assert_eq!(easu_con(320, 240, 640, 480), [0.5, 0.5, -0.25, -0.25]);
        // 1:1: identity sampling (offset 0).
        assert_eq!(easu_con(64, 32, 64, 32), [1.0, 1.0, 0.0, 0.0]);
        assert_eq!(rcas_con(0.0), 1.0);
        assert_eq!(rcas_con(2.0), 0.25);
    }

    #[test]
    fn constant_images_stay_constant() {
        for c in [[0, 0, 0], [255, 255, 255], [17, 200, 99]] {
            let src = img(9, 7, |_, _| c);
            let up = easu(&src, 9, 7, 23, 16);
            assert!(
                up.chunks(4).all(|p| p[..3] == c && p[3] == 255),
                "easu {c:?}"
            );
            // RCAS keeps constants up to its medium-precision reciprocal
            // (the original darkens by < 0.4 %, e.g. 255 → 254).
            let sh = rcas(&up, 23, 16, rcas_con(0.0));
            assert!(max_diff(&sh, &up) <= 1, "rcas {c:?}");
        }
    }

    #[test]
    fn easu_one_to_one_keeps_flat_regions_and_edges() {
        // At 1:1 every output lands on a texel centre (pp = 0): in flat
        // regions the window is 0 at distance 1 and 2, so EASU is identity.
        // A straight vertical edge is also kept exactly (taps across the
        // edge have zero weight at integer distances along the gradient).
        let src = img(
            12,
            10,
            |x, _| if x < 6 { [10, 20, 30] } else { [200, 180, 160] },
        );
        assert_eq!(easu(&src, 12, 10, 12, 10), src);
    }

    #[test]
    fn rcas_known_values() {
        // Grey cross: centre 0.5 (128/255 ≈ 0.50196), ring 64/255.
        // con = 1: lobe = max(-hitMin, hitMax) = max(-0.2510, -0.1660)
        // = -0.1660 → (4 lobe·ring + e) / (4 lobe + 1) ≈ 1.0 → 255.
        let src = img(
            3,
            3,
            |x, y| if (x, y) == (1, 1) { [128; 3] } else { [64; 3] },
        );
        let v = px(&rcas(&src, 3, 3, 1.0), 3, 1, 1);
        assert!(v.iter().all(|&c| c >= 254), "{v:?}");
        // 2 stops (con 0.25): lobe ≈ -0.0415 → (0.50196 − 0.0415) / 0.834
        // ≈ 0.5521 → 141 (hand-computed with exact rcp; med rcp is within 1).
        let v = px(&rcas(&src, 3, 3, rcas_con(2.0)), 3, 1, 1);
        assert!(v.iter().all(|&c| c.abs_diff(141) <= 1), "{v:?}");
        // Black ring around a white centre: hitMin = 0/0 is skipped; hitMax
        // = (1 − 1)/(0 − 4) = 0 → lobe 0 → centre ≈ 1 (med rcp: 254).
        let src = img(
            3,
            3,
            |x, y| if (x, y) == (1, 1) { [255; 3] } else { [0; 3] },
        );
        assert_eq!(px(&rcas(&src, 3, 3, 1.0), 3, 1, 1), [254; 3]);
        // White ring around a black centre: hitMax = 0/0 is skipped; hitMin
        // = min(1, 0)/4 = 0 → lobe 0 → centre stays 0.
        let src = img(
            3,
            3,
            |x, y| if (x, y) == (1, 1) { [0; 3] } else { [255; 3] },
        );
        assert_eq!(px(&rcas(&src, 3, 3, 1.0), 3, 1, 1), [0; 3]);
        // All white: hitMax skipped, lobe = max(−0.25 → −0.1875 limit)
        // → (1 − 0.75) · rcp(0.25) ≈ 0.997 → 254 (the original does the same).
        let src = img(3, 3, |_, _| [255; 3]);
        assert_eq!(px(&rcas(&src, 3, 3, 1.0), 3, 1, 1), [254; 3]);
    }

    #[test]
    #[allow(clippy::needless_range_loop)]
    fn easu_output_stays_inside_the_inner_quad() {
        // Deringing: every output channel lies between min and max of the
        // 2×2 texels around its sample point (computed independently here).
        let mut s = 7u64;
        let (w, h, ow, oh) = (13u32, 11u32, 29u32, 24u32);
        let src = img(w, h, |_, _| [rng(&mut s), rng(&mut s), rng(&mut s)]);
        let con = easu_con(w, h, ow, oh);
        for oy in 0..oh {
            for ox in 0..ow {
                let sx = (ox as f64 + 0.5) * w as f64 / ow as f64 - 0.5;
                let sy = (oy as f64 + 0.5) * h as f64 / oh as f64 - 0.5;
                let (fx, fy) = (sx.floor() as i64, sy.floor() as i64);
                let p = easu_pixel(&src, w, h, con, ox, oy);
                for k in 0..3 {
                    let q: Vec<f32> = [(0, 0), (1, 0), (0, 1), (1, 1)]
                        .iter()
                        .map(|&(dx, dy)| texel(&src, w, h, fx + dx, fy + dy)[k])
                        .collect();
                    let lo = q.iter().cloned().fold(f32::INFINITY, f32::min);
                    let hi = q.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
                    assert!(
                        p[k] >= lo && p[k] <= hi,
                        "({ox},{oy}) ch {k}: {} ∉ [{lo},{hi}]",
                        p[k]
                    );
                }
            }
        }
    }

    /// A diagonal edge (slope 1/2) upscaled 8 → 20: one output row, pinned.
    fn diagonal_row() -> Vec<u8> {
        let src = img(8, 8, |x, y| {
            if 2 * x > y + 3 {
                [230, 120, 40]
            } else {
                [20, 60, 200]
            }
        });
        let up = easu(&src, 8, 8, 20, 20);
        (0..20).map(|x| px(&up, 20, x, 9)[0]).collect()
    }

    #[test]
    fn easu_diagonal_edge_pinned() {
        // Regression pin (values from this implementation, cross-checked by
        // the GPU differential tests, which port the original separately):
        // guards the anisotropic kernel (direction rotation, stretch), which
        // the symmetry tests cannot see.
        assert_eq!(diagonal_row(), PINNED_ROW);
    }

    fn mirror_x(v: &[u8], w: u32, h: u32) -> Vec<u8> {
        img(w, h, |x, y| px(v, w, w - 1 - x, y))
    }

    fn mirror_y(v: &[u8], w: u32, h: u32) -> Vec<u8> {
        img(w, h, |x, y| px(v, w, x, h - 1 - y))
    }

    fn transpose(v: &[u8], w: u32, h: u32) -> Vec<u8> {
        img(h, w, |x, y| px(v, w, y, x))
    }

    #[test]
    fn fsr_is_mirror_and_transpose_symmetric() {
        // FSR is symmetric under mirroring and transposition (the 12-tap
        // pattern, bilinear corner weights and the direction analysis are);
        // a wrong tap offset or a swapped direction component breaks this.
        // Float rounding may differ between the two orders → ±2.
        let mut s = 99u64;
        let (w, h) = (16u32, 16u32);
        let src = img(w, h, |x, y| {
            let n = rng(&mut s) / 4;
            let base = if x * 3 + y * 2 < 30 { 40 } else { 190 };
            [base + n, base / 2 + n, 255 - base - n / 2]
        });
        let (ow, oh) = (40u32, 40u32);
        let out = fsr(&src, w, h, ow, oh, 0.2);
        let m = fsr(&mirror_x(&src, w, h), w, h, ow, oh, 0.2);
        let dm = max_diff(&mirror_x(&out, ow, oh), &m);
        let my = fsr(&mirror_y(&src, w, h), w, h, ow, oh, 0.2);
        let dmy = max_diff(&mirror_y(&out, ow, oh), &my);
        assert!(dm <= 2 && dmy <= 2, "mirror x {dm}, mirror y {dmy}");
        // Transposition is symmetric except where the gradient vanishes
        // (`zro`: FSR then picks direction (1, 0)): allow a few pixels.
        let t = fsr(&transpose(&src, w, h), h, w, oh, ow, 0.2);
        let tt = transpose(&out, ow, oh);
        let off = tt
            .iter()
            .zip(&t)
            .filter(|(a, b)| a.abs_diff(**b) > 2)
            .count();
        assert!(
            off * 100 < t.len(),
            "transpose: {off} of {} channels off",
            t.len()
        );
    }

    #[test]
    fn easu_edges_are_sharper_than_bilinear() {
        // 2× upscale of a diagonal black/white edge: EASU produces fewer
        // in-between pixels than plain bilinear interpolation.
        let (w, h) = (16u32, 16u32);
        let src = img(w, h, |x, y| if x > y { [255; 3] } else { [0; 3] });
        let up = easu(&src, w, h, 32, 32);
        let mut bil = Vec::new();
        for oy in 0..32u32 {
            for ox in 0..32u32 {
                let sx = (ox as f32 + 0.5) * 0.5 - 0.5;
                let sy = (oy as f32 + 0.5) * 0.5 - 0.5;
                let (fx, fy) = (sx.floor(), sy.floor());
                let (ax, ay) = (sx - fx, sy - fy);
                let t = |dx: i64, dy: i64| texel(&src, w, h, fx as i64 + dx, fy as i64 + dy)[0];
                let v = (t(0, 0) * (1.0 - ax) + t(1, 0) * ax) * (1.0 - ay)
                    + (t(0, 1) * (1.0 - ax) + t(1, 1) * ax) * ay;
                bil.push(to_byte(v));
            }
        }
        let mid = |v: u8| (32..=223).contains(&v);
        let easu_mid = up.chunks(4).filter(|p| mid(p[0])).count();
        let bil_mid = bil.iter().filter(|&&v| mid(v)).count();
        assert!(easu_mid < bil_mid, "easu {easu_mid} vs bilinear {bil_mid}");
    }
}
