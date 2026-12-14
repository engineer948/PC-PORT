// SPDX-License-Identifier: GPL-3.0-or-later
//! Forced bilinear texture filtering (D81): the flag makes a nearest-sampled
//! scene identical to the same scene with TEX1 MMAG = 1, also in the D79
//! shadow renderers, whatever the order of `set_scale` and the flag.

use pc_port_gpu_ps2::{reg, Frame, Gs};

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

/// Draws a 10x10-texel checker-ish texture magnified onto a 40x30 sprite.
fn scene(gs: &mut Gs, mmag: bool) {
    // 8x8 PSMCT32 texture at TBP 64 (upload through IMAGE mode).
    ad(
        gs,
        &[
            (reg::BITBLTBUF, 64 << 32 | 1 << 48),
            (reg::TRXPOS, 0),
            (reg::TRXREG, 8 | 8 << 32),
            (reg::TRXDIR, 0),
        ],
    );
    gs.gif_qword(&q(16 | 1 << 15 | 2 << 58, 0));
    for i in 0..16u64 {
        let px = |k: u64| {
            let n = i * 4 + k;
            let (x, y) = (n % 8, n / 8);
            0xFF00_0000u64 | ((x * 36) << 16) | ((y * 30) << 8) | ((x ^ y) * 30)
        };
        gs.gif_qword(&q(px(0) | px(1) << 32, px(2) | px(3) << 32));
    }
    let off = 2048u64 << 4;
    ad(
        gs,
        &[
            (reg::FRAME_1, 1 << 16),
            (reg::XYOFFSET_1, off | off << 32),
            (reg::SCISSOR_1, 63 << 16 | 47 << 48),
            // TBP 64, TBW 1, PSMCT32, 8x8, TCC, decal
            (
                reg::TEX0_1,
                64 | 1 << 14 | 3 << 26 | 3 << 30 | 1 << 34 | 1 << 35,
            ),
            (reg::TEX1_1, ((mmag as u64) << 5) | 1),
            // sprite, TME, FST
            (reg::PRIM, 6 | 1 << 4 | 1 << 8),
            (reg::UV, 0),
            (reg::XYZ2, (off + 5 * 16) | ((off + 4 * 16) << 16)),
            (reg::UV, (8 * 16) | ((8 * 16) << 16)),
            (reg::XYZ2, (off + 45 * 16) | ((off + 34 * 16) << 16)),
        ],
    );
}

fn shot(gs: &Gs) -> Frame {
    gs.snapshot_scaled(1, [1 << 9, 0], [63 << 32 | 47 << 44, 0])
        .unwrap()
}

fn render(mmag: bool, flag: bool, scale: u32, flag_first: bool) -> Frame {
    let mut gs = Gs::default();
    if flag_first {
        gs.set_texture_filter(flag);
    }
    gs.set_scale(scale).unwrap();
    gs.set_texture_filter(flag);
    scene(&mut gs, mmag);
    shot(&gs)
}

#[test]
fn forced_flag_equals_tex1_mmag() {
    let want = render(true, false, 1, false);
    let nearest = render(false, false, 1, false);
    assert_ne!(want.rgba, nearest.rgba, "scene must distinguish filters");
    let mut gs = Gs::default();
    assert!(!gs.texture_filter());
    gs.set_texture_filter(true);
    assert!(gs.texture_filter());
    scene(&mut gs, false);
    assert_eq!(shot(&gs), want);
}

#[test]
fn flag_off_leaves_nearest_unchanged() {
    let mut gs = Gs::default();
    gs.set_texture_filter(true);
    gs.set_texture_filter(false);
    scene(&mut gs, false);
    assert_eq!(shot(&gs), render(false, false, 1, false));
}

#[test]
fn shadows_filter_too() {
    for scale in [2u32, 4] {
        let want = render(true, false, scale, false);
        assert_ne!(want, render(false, false, scale, false));
        // flag set before set_scale (shadows clone it) and after (forwarded)
        let mut before = Gs::default();
        before.set_texture_filter(true);
        before.set_scale(scale).unwrap();
        scene(&mut before, false);
        assert_eq!(shot(&before), want, "flag before scale {scale}");
        assert_eq!(render(false, true, scale, false), want, "flag after");
        assert_eq!(render(false, true, scale, true), want, "both");
    }
}
