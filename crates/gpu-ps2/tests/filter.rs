// SPDX-License-Identifier: GPL-3.0-or-later
//! Bilinear filtering and the TEX1 magnification/minification choice (D48).
//! Expected values are worked out by hand: sample point = coordinate − 0.5
//! texel, weights in 1/16 steps, `sum >> 8`.

use pc_port_gpu_ps2::{mem, reg, Gs};

fn q(lo: u64, hi: u64) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&lo.to_le_bytes());
    b[8..].copy_from_slice(&hi.to_le_bytes());
    b
}
fn ad(gs: &mut Gs, writes: &[(u8, u64)]) {
    gs.gif_qword(&q(writes.len() as u64 | 1 << 15 | 1 << 60, 0xE));
    for &(r, d) in writes {
        gs.gif_qword(&q(d, r as u64));
    }
}
fn px(gs: &Gs, x: u32, y: u32) -> u32 {
    gs.vram[mem::addr(mem::PSMCT32, 0, 10, x, y).unwrap()]
}
fn xyz(x: u64, y: u64) -> u64 {
    (x << 4) | (y << 4) << 16
}
fn uv(u: u64, v: u64) -> u64 {
    (u << 4) | (v << 4) << 16
}

const TBP: u64 = 0x3000;
const TME: u64 = 1 << 4;
const FST: u64 = 1 << 8;
/// TEX1 MMAG = 1 (linear).
const MMAG: u64 = 1 << 5;
/// TEX1 LCM = 1 (LOD = K).
const LCM: u64 = 1;

/// 640×448 frame; 4×4 PSMCT32 texture, red = 10 × (4 y + x), alpha 0x80;
/// DECAL, TCC = 1, CLAMP mode 1 on both axes.
fn setup(gs: &mut Gs, tex1: u64) {
    for y in 0..4 {
        for x in 0..4 {
            let a = mem::addr(mem::PSMCT32, TBP as u32 * 64, 1, x, y).unwrap();
            gs.vram[a] = 0x8000_0000 | (10 * (4 * y + x));
        }
    }
    ad(
        gs,
        &[
            (reg::FRAME_1, 10 << 16),
            (reg::SCISSOR_1, 639 << 16 | 447 << 48),
            (reg::XYOFFSET_1, 0),
            (
                reg::TEX0_1,
                TBP | 1 << 14 | 2 << 26 | 2 << 30 | 1 << 34 | 1 << 35,
            ),
            (reg::TEX1_1, tex1),
            (reg::CLAMP_1, 1 | 1 << 2),
        ],
    );
}

/// 8×8 sprite at (10, 10) showing the 4×4 texture 2:1, so pixel i samples
/// u = i / 2 texels.
fn magnified(gs: &mut Gs) {
    ad(
        gs,
        &[
            (reg::PRIM, 6 | TME | FST),
            (reg::UV, uv(0, 0)),
            (reg::XYZ2, xyz(10, 10)),
            (reg::UV, uv(4, 4)),
            (reg::XYZ2, xyz(18, 18)),
        ],
    );
}

fn red_row(gs: &Gs, j: u32) -> Vec<u32> {
    (0..8).map(|i| px(gs, 10 + i, 10 + j) & 0xFF).collect()
}

#[test]
fn bilinear_magnification_interpolates_between_texel_centres() {
    let mut gs = Gs::default();
    setup(&mut gs, LCM | MMAG);
    magnified(&mut gs);
    // Row j = 1: v = 0.5 → exactly texel row 0. Pixel i: u − 0.5 = (i − 1) / 2;
    // i = 0 clamps to texel 0; odd i hit a texel centre, even i are halfway.
    assert_eq!(red_row(&gs, 1), [0, 0, 5, 10, 15, 20, 25, 30]);
    // Row j = 2: halfway between rows 0 and 1 (+40 per row → +20).
    assert_eq!(red_row(&gs, 2), [20, 20, 25, 30, 35, 40, 45, 50]);
    // Alpha is filtered too (all 0x80 here) and stays 0x80.
    assert_eq!(px(&gs, 12, 12) >> 24, 0x80);
    assert_eq!(gs.unsupported.mipmapped_prims, 0);
}

#[test]
fn nearest_magnification_is_unchanged() {
    let mut gs = Gs::default();
    setup(&mut gs, LCM);
    magnified(&mut gs);
    assert_eq!(red_row(&gs, 1), [0, 0, 10, 10, 20, 20, 30, 30]);
}

/// LCM = 1: LOD = K. K > 0 selects MMIN (here nearest) even when MMAG is
/// linear; MMIN = 1 (or 4/5: linear on the base level) filters again.
#[test]
fn lod_k_selects_the_minification_filter() {
    let k = |v: i64| ((v as u64) & 0xFFF) << 32;
    let mut gs = Gs::default();
    setup(&mut gs, LCM | MMAG | k(16)); // LOD = +1.0, MMIN = 0 nearest
    magnified(&mut gs);
    assert_eq!(red_row(&gs, 1), [0, 0, 10, 10, 20, 20, 30, 30]);
    for mmin in [1u64, 4, 5] {
        let mut gs = Gs::default();
        setup(&mut gs, LCM | k(16) | mmin << 6);
        magnified(&mut gs);
        assert_eq!(
            red_row(&gs, 1),
            [0, 0, 5, 10, 15, 20, 25, 30],
            "MMIN {mmin}"
        );
    }
    // K = −1.0 → magnification again → MMAG.
    let mut gs = Gs::default();
    setup(&mut gs, LCM | MMAG | k(-16));
    magnified(&mut gs);
    assert_eq!(red_row(&gs, 1), [0, 0, 5, 10, 15, 20, 25, 30]);
    // MXL > 0 with a mipmap MMIN is reported (level 0 only).
    let mut gs = Gs::default();
    setup(&mut gs, LCM | 2 << 2 | 4 << 6);
    magnified(&mut gs);
    assert_eq!(gs.unsupported.mipmapped_prims, 1);
}

/// LCM = 0: LOD = log2(1/|q|) + K. Two STQ triangles map the texture 4:1;
/// with q = 1 (LOD 0 → MMAG linear) pixel (4, 2) lies halfway between texels
/// 0 and 1, with q = 1/4 (LOD 2 → MMIN nearest) it shows texel 1.
#[test]
fn lod_from_q_chooses_between_mmag_and_mmin() {
    for (q, want) in [(1.0f32, 5), (0.25, 10)] {
        let mut gs = Gs::default();
        setup(&mut gs, MMAG);
        let st = |s: f32, t: f32| ((s * q).to_bits() as u64) | ((t * q).to_bits() as u64) << 32;
        let rgbaq = 0x8080_8080u64 | (q.to_bits() as u64) << 32;
        let mut w = vec![(reg::PRIM, 3 | TME)];
        for (x, y) in [(0, 0), (16, 0), (0, 16), (16, 0), (16, 16), (0, 16)] {
            w.push((reg::ST, st(x as f32 / 16.0, y as f32 / 16.0)));
            w.push((reg::RGBAQ, rgbaq));
            w.push((reg::XYZ2, xyz(x, y)));
        }
        ad(&mut gs, &w);
        assert_eq!(px(&gs, 4, 2) & 0xFF, want, "q {q}");
    }
}
