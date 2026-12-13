// SPDX-License-Identifier: GPL-3.0-or-later
//! Internal resolution scaling (D79). The proof obligation: a scene drawn at
//! scale N (real GS + N² − 1 shifted shadow renderers, interleaved) is
//! exactly the same scene with every coordinate multiplied by N drawn
//! natively into an N× larger frame buffer. Plus: the guest-visible GS is
//! unchanged by scaling, and scaling switched on mid-primitive is seamless.

use pc_port_gpu_ps2::{reg, Frame, Gs, SCALES};

fn q(lo: u64, hi: u64) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&lo.to_le_bytes());
    b[8..].copy_from_slice(&hi.to_le_bytes());
    b
}

/// A+D writes as one PACKED packet.
fn ad(gs: &mut Gs, writes: &[(u8, u64)]) {
    gs.gif_qword(&q(writes.len() as u64 | 1 << 15 | 1 << 60, 0xE));
    for &(r, d) in writes {
        gs.gif_qword(&q(d, r as u64));
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + ((self.next() >> 11) % (hi - lo + 1) as u64) as i64
    }
}

const W: u64 = 64;
const H: u64 = 48;
const OFF: u64 = 2048 << 4;

/// One primitive of a scene in native 12.4 coordinates.
#[derive(Clone)]
struct Prim {
    prim: u64,
    verts: Vec<(i64, i64, u32, u32)>, // x, y (12.4), rgba, z
    scissor: (u64, u64, u64, u64),
    ztest: bool,
}

fn scene(r: &mut Rng, n: usize, gouraud: bool) -> Vec<Prim> {
    (0..n)
        .map(|_| {
            let prim = if r.range(0, 3) == 0 { 6 } else { 3 };
            let nv = if prim == 6 { 2 } else { 3 };
            let x0 = r.range(0, 40);
            let y0 = r.range(0, 30);
            let scissor = (
                x0 as u64,
                r.range(x0 + 4, W as i64 - 1) as u64,
                y0 as u64,
                r.range(y0 + 4, H as i64 - 1) as u64,
            );
            let verts = (0..nv)
                .map(|_| {
                    // Half the vertices on pixel centres (top-left ties).
                    let snap = r.range(0, 1) == 0;
                    let c = |r: &mut Rng, hi: i64| {
                        let v = r.range(-8 * 16, (hi + 8) * 16);
                        if snap {
                            v & !15
                        } else {
                            v
                        }
                    };
                    (
                        c(r, W as i64),
                        c(r, H as i64),
                        r.next() as u32 | 0x8000_0000,
                        r.next() as u32 & 0xFF_FFFF,
                    )
                })
                .collect();
            Prim {
                prim: prim | if gouraud { 1 << 3 } else { 0 },
                verts,
                scissor,
                ztest: gouraud,
            }
        })
        .collect()
}

/// Draws `scene` with every coordinate × `mul` into a frame of FBW `mul`
/// (64·mul pixels wide) at FBP 0, Z32 at FBP 0x100.
fn draw(gs: &mut Gs, scene: &[Prim], mul: u64) {
    ad(
        gs,
        &[
            (reg::FRAME_1, mul << 16),
            (reg::ZBUF_1, 0x100),
            (reg::XYOFFSET_1, OFF | OFF << 32),
        ],
    );
    for p in scene {
        let (x0, x1, y0, y1) = p.scissor;
        let test = if p.ztest { 1 << 16 | 3 << 17 } else { 0 };
        ad(
            gs,
            &[
                (
                    reg::SCISSOR_1,
                    (x0 * mul)
                        | (x1 * mul + mul - 1) << 16
                        | (y0 * mul) << 32
                        | (y1 * mul + mul - 1) << 48,
                ),
                (reg::TEST_1, test),
                (reg::PRIM, p.prim),
            ],
        );
        for &(x, y, c, z) in &p.verts {
            let xr = (OFF as i64 + x * mul as i64) as u64;
            let yr = (OFF as i64 + y * mul as i64) as u64;
            ad(
                gs,
                &[
                    (reg::RGBAQ, c as u64 | 0x3F80_0000 << 32),
                    (reg::XYZ2, xr | yr << 16 | (z as u64) << 32),
                ],
            );
        }
    }
}

/// PMODE / DISPFB / DISPLAY for a `w`×`h` PSMCT32 frame at FBP 0.
fn display(fbw: u64, w: u64, h: u64) -> (u64, [u64; 2], [u64; 2]) {
    (1, [fbw << 9, 0], [(w - 1) << 32 | (h - 1) << 44, 0])
}

fn shot(gs: &Gs, fbw: u64, w: u64, h: u64) -> Frame {
    let (p, f, d) = display(fbw, w, h);
    gs.snapshot_scaled(p, f, d).unwrap()
}

fn scaled_vs_native(seed: u64, gouraud: bool) {
    let mut r = Rng(seed);
    let sc = scene(&mut r, 40, gouraud);
    for n in [2u64, 4] {
        let mut up = Gs::default();
        up.set_scale(n as u32).unwrap();
        draw(&mut up, &sc, 1);
        let a = shot(&up, 1, W, H);
        let mut big = Gs::default();
        draw(&mut big, &sc, n);
        let b = shot(&big, n, W * n, H * n);
        assert_eq!((a.width, a.height), (b.width, b.height));
        if a.rgba != b.rgba {
            let i = a
                .rgba
                .iter()
                .zip(&b.rgba)
                .position(|(x, y)| x != y)
                .unwrap()
                / 4;
            panic!(
                "seed {seed} scale {n}: first difference at ({}, {})",
                i as u32 % a.width,
                i as u32 / a.width
            );
        }
    }
}

#[test]
fn flat_scene_at_scale_n_equals_coordinates_times_n() {
    for seed in 1..=12 {
        scaled_vs_native(seed, false);
    }
}

#[test]
fn gouraud_depth_tested_scene_at_scale_n_equals_coordinates_times_n() {
    for seed in 100..=111 {
        scaled_vs_native(seed, true);
    }
}

#[test]
fn guest_visible_gs_is_unchanged_by_scaling() {
    let mut r = Rng(7);
    let sc = scene(&mut r, 60, true);
    let mut plain = Gs::default();
    plain.record = Some(Vec::new());
    draw(&mut plain, &sc, 1);
    let mut up = Gs::default();
    up.record = Some(Vec::new());
    up.set_scale(4).unwrap();
    draw(&mut up, &sc, 1);
    assert_eq!(up.scale(), 4);
    assert!(up.vram == plain.vram, "real GS VRAM changed by scaling");
    assert_eq!(up.prims_drawn, plain.prims_drawn);
    assert_eq!(up.record, plain.record);
    assert_eq!(up.events, plain.events);
    // Back to 1×: identical to never scaling.
    up.set_scale(1).unwrap();
    assert_eq!(up, plain);
    let (p, f, d) = display(1, W, H);
    assert_eq!(up.snapshot_scaled(p, f, d), plain.snapshot(p, f, d));
}

#[test]
fn scaling_switched_on_mid_strip_is_seamless() {
    // A triangle strip of 6 vertices; scaling turned on after the second.
    let verts: Vec<(i64, i64)> = vec![(3, 5), (60, 2), (8, 40), (50, 44), (20, 47), (63, 30)];
    let run = |switch_at: Option<usize>| {
        let mut gs = Gs::default();
        if switch_at.is_none() {
            gs.set_scale(2).unwrap();
        }
        ad(
            &mut gs,
            &[
                (reg::FRAME_1, 1 << 16),
                (reg::SCISSOR_1, (W - 1) << 16 | (H - 1) << 48),
                (reg::XYOFFSET_1, OFF | OFF << 32),
                (reg::PRIM, 4),
            ],
        );
        for (i, &(x, y)) in verts.iter().enumerate() {
            if switch_at == Some(i) {
                gs.set_scale(2).unwrap();
            }
            let c = 0x8000_0000 | (i as u64 * 40) << 8 | 0x40;
            ad(
                &mut gs,
                &[
                    (reg::RGBAQ, c),
                    (
                        reg::XYZ2,
                        (OFF + x as u64 * 16 + 5) | (OFF + y as u64 * 16 + 3) << 16,
                    ),
                ],
            );
        }
        shot(&gs, 1, W, H)
    };
    let from_start = run(None);
    // The first triangle is kicked by vertex 2: switching after vertex 1 must
    // give the same frame as scaling from the start.
    assert_eq!(run(Some(2)), from_start);
}

#[test]
fn uploads_reach_the_shadows() {
    // 8×8 PSMCT32 texture of one colour at TBP 0x200, drawn as a textured
    // sprite (FST) over the whole frame at 4×: every output pixel has it.
    let mut gs = Gs::default();
    gs.set_scale(4).unwrap();
    ad(
        &mut gs,
        &[
            (reg::BITBLTBUF, 0x200 << 32 | 1 << 48),
            (reg::TRXPOS, 0),
            (reg::TRXREG, 8 | 8 << 32),
            (reg::TRXDIR, 0),
        ],
    );
    gs.gif_qword(&q(16 | 1 << 15 | 2 << 58, 0)); // IMAGE, 16 qwords
    for _ in 0..16 {
        let c = 0x8033_6699u64;
        gs.gif_qword(&q(c | c << 32, c | c << 32));
    }
    ad(
        &mut gs,
        &[
            (reg::FRAME_1, 1 << 16),
            (reg::SCISSOR_1, (W - 1) << 16 | (H - 1) << 48),
            (reg::XYOFFSET_1, 0),
            // TEX0: TBP 0x200, TBW 1, PSMCT32, TW = TH = 3 (8), TCC, DECAL.
            (
                reg::TEX0_1,
                0x200 | 1 << 14 | 3 << 26 | 3 << 30 | 1 << 34 | 1 << 35,
            ),
            (reg::PRIM, 6 | 1 << 4 | 1 << 8),
            (reg::UV, 0),
            (reg::XYZ2, 0),
            (reg::UV, 8 << 4 | (8 << 4) << 16),
            (reg::XYZ2, (W << 4) | (H << 4) << 16),
        ],
    );
    let f = shot(&gs, 1, W, H);
    assert_eq!((f.width, f.height), (W as u32 * 4, H as u32 * 4));
    assert!(f
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| *p == [0x99, 0x66, 0x33, 255]));
}

#[test]
fn only_supported_scales() {
    let mut gs = Gs::default();
    for n in SCALES {
        gs.set_scale(n).unwrap();
        assert_eq!(gs.scale(), n);
    }
    for n in [0, 3, 8, 16] {
        assert!(gs.set_scale(n).is_err());
    }
    assert_eq!(gs.scale(), 4);
}
