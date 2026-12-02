// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic GIF packets → expected pixels (D39). Expected values are
//! written out by hand; the fill-rule test checks that two triangles sharing
//! an edge cover every pixel exactly once.

use pc_port_gpu_ps2::{mem, reg, Gs};

fn q(lo: u64, hi: u64) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&lo.to_le_bytes());
    b[8..].copy_from_slice(&hi.to_le_bytes());
    b
}

/// GIFtag: nloop, eop, flg, nreg, regs.
fn tag(nloop: u64, flg: u64, nreg: u64, regs: u64) -> [u8; 16] {
    q(nloop | 1 << 15 | flg << 58 | nreg << 60, regs)
}

/// A+D writes as one PACKED packet.
fn ad(writes: &[(u8, u64)]) -> Vec<[u8; 16]> {
    let mut v = vec![tag(writes.len() as u64, 0, 1, 0xE)];
    v.extend(writes.iter().map(|&(r, d)| q(d, r as u64)));
    v
}

fn feed(gs: &mut Gs, qs: &[[u8; 16]]) {
    for x in qs {
        gs.gif_qword(x);
    }
}

/// 640×448 PSMCT32 frame at FBP 0, full scissor, no offset.
fn setup(gs: &mut Gs) {
    feed(
        gs,
        &ad(&[
            (reg::FRAME_1, 10 << 16),                // FBP 0, FBW 10 (640 px), PSMCT32
            (reg::SCISSOR_1, 639 << 16 | 447 << 48), // 0..639 × 0..447
            (reg::XYOFFSET_1, 0),
        ]),
    );
}

fn px(gs: &Gs, x: u32, y: u32) -> u32 {
    gs.vram[mem::addr(mem::PSMCT32, 0, 10, x, y).unwrap()]
}

fn xyz(x: u64, y: u64) -> u64 {
    (x << 4) | (y << 4) << 16
}

#[test]
fn sprite_fills_its_rectangle_half_open() {
    let mut gs = Gs::default();
    setup(&mut gs);
    feed(
        &mut gs,
        &ad(&[
            (reg::PRIM, 6),            // sprite
            (reg::RGBAQ, 0x8000_00FF), // red, a = 0x80
            (reg::XYZ2, xyz(10, 20)),
            (reg::XYZ2, xyz(30, 25)),
        ]),
    );
    assert_eq!(px(&gs, 10, 20), 0x8000_00FF);
    assert_eq!(px(&gs, 29, 24), 0x8000_00FF);
    assert_eq!(px(&gs, 30, 24), 0); // right edge excluded
    assert_eq!(px(&gs, 29, 25), 0); // bottom edge excluded
    assert_eq!(px(&gs, 9, 20), 0);
    assert_eq!(gs.prims_drawn, 1);
}

#[test]
fn packed_rgbaq_and_xyz2_and_scissor() {
    let mut gs = Gs::default();
    setup(&mut gs);
    feed(
        &mut gs,
        &ad(&[(reg::SCISSOR_1, 15 | 639 << 16 | 447 << 48)]),
    ); // x0 = 15
       // PACKED with PRE: prim sprite; regs RGBAQ, XYZ2, XYZ2.
    let t = q(1 | 1 << 15 | 1 << 46 | 6 << 47 | 3 << 60, 0x551);
    feed(
        &mut gs,
        &[
            t,
            q(0x11 | 0x22 << 32, 0x33 | 0x44 << 32), // r g | b a
            q(10 << 4, 0),                           // (10, 0)
            q(20 << 4 | (2 << 4) << 32, 0),
        ],
    );
    assert_eq!(px(&gs, 15, 0), 0x4433_2211);
    assert_eq!(px(&gs, 14, 0), 0); // scissored
}

#[test]
fn shared_edge_is_drawn_exactly_once() {
    // Square 0..16 split along its diagonal; flat colours 1 and 2.
    let draw = |c: u64, v: [(u64, u64); 3]| {
        let mut gs = Gs::default();
        setup(&mut gs);
        let mut w = vec![(reg::PRIM, 3), (reg::RGBAQ, c)];
        w.extend(v.iter().map(|&(x, y)| (reg::XYZ2, xyz(x, y))));
        feed(&mut gs, &ad(&w));
        (0..20u32)
            .flat_map(|y| (0..20u32).map(move |x| (x, y)))
            .filter(|&(x, y)| px(&gs, x, y) != 0)
            .collect::<Vec<_>>()
    };
    let a = draw(1, [(0, 0), (16, 0), (0, 16)]);
    let b = draw(2, [(16, 0), (16, 16), (0, 16)]);
    assert!(a.iter().all(|p| !b.contains(p)), "overlap");
    assert_eq!(a.len() + b.len(), 256);
    assert_eq!(a.len(), 136); // x + y < 16 (the diagonal belongs to the other one)
}

/// The same with the other diagonal, odd sizes and reversed vertex order
/// (both windings), including sub-pixel coordinates.
#[test]
fn shared_edges_any_winding() {
    let cover = |v: [(u64, u64); 3]| {
        let mut gs = Gs::default();
        setup(&mut gs);
        let mut w = vec![(reg::PRIM, 3), (reg::RGBAQ, 7)];
        w.extend(v.iter().map(|&(x, y)| (reg::XYZ2, x | y << 16))); // raw 12.4
        feed(&mut gs, &ad(&w));
        (0..40u32)
            .flat_map(|y| (0..40u32).map(move |x| (x, y)))
            .filter(|&(x, y)| px(&gs, x, y) != 0)
            .collect::<Vec<_>>()
    };
    // Quad (3.5, 2.25) .. (29.75, 21.5), split along (x0,y1)-(x1,y0).
    let (x0, y0, x1, y1) = (56, 36, 476, 344);
    for flip in [false, true] {
        let mut t1 = [(x0, y0), (x1, y0), (x0, y1)];
        let mut t2 = [(x1, y0), (x1, y1), (x0, y1)];
        if flip {
            t1.reverse();
            t2.reverse();
        }
        let (a, b) = (cover(t1), cover(t2));
        assert!(a.iter().all(|p| !b.contains(p)), "overlap (flip {flip})");
        // Pixels whose centre lies in [3.5, 29.75) × [2.25, 21.5): x 4..=29, y 3..=21.
        assert_eq!(a.len() + b.len(), 26 * 19, "flip {flip}");
    }
}

#[test]
fn image_transfer_and_snapshot() {
    let mut gs = Gs::default();
    feed(
        &mut gs,
        &ad(&[
            (reg::BITBLTBUF, 10 << 48),        // DBP 0, DBW 10, PSMCT32
            (reg::TRXPOS, 16 << 32 | 8 << 48), // dst (16, 8)
            (reg::TRXREG, 4 | 2 << 32),        // 4 × 2 pixels
            (reg::TRXDIR, 0),                  // host → local
        ]),
    );
    let img = tag(2, 2, 0, 0); // IMAGE, 2 qwords
    feed(
        &mut gs,
        &[
            img,
            q(0x2_0000_0001, 0x4_0000_0003),
            q(0x6_0000_0005, 0x8_0000_0007),
        ],
    );
    assert_eq!(px(&gs, 16, 8), 1);
    assert_eq!(px(&gs, 19, 8), 4);
    assert_eq!(px(&gs, 16, 9), 5);
    assert_eq!(px(&gs, 19, 9), 8);
    // Display: circuit 1, DISPFB FBP 0, FBW 10; DISPLAY 640 × 448, MAGH 3 (×4 → 2560 VCK).
    let dispfb = 10 << 9;
    let display = 3 << 23 | 2559u64 << 32 | 447u64 << 44;
    let f = gs.snapshot(1, [dispfb, 0], [display, 0]).unwrap();
    assert_eq!((f.width, f.height), (640, 448));
    let o = ((8 * 640 + 16) * 4) as usize;
    assert_eq!(&f.rgba[o..o + 4], &[1, 0, 0, 255]);
    assert_eq!(gs.snapshot(0, [0; 2], [0; 2]), None); // display off
}

#[test]
fn reglist_writes_two_registers_per_qword() {
    let mut gs = Gs::default();
    setup(&mut gs);
    // REGLIST, nloop 1, nreg 3: PRIM, RGBAQ, XYZ2 (odd count: last half is padding).
    let t = tag(1, 1, 3, 0x5 << 8 | 0x1 << 4);
    feed(&mut gs, &[t, q(0, 0xFF00), q(xyz(3, 4), 0xDEAD)]);
    assert_eq!(px(&gs, 3, 4), 0xFF00);
    assert!(gs.gif_is_idle());
}

#[test]
fn png_has_signature_and_header() {
    let png = pc_port_gpu_ps2::png::encode(2, 1, &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&png[12..16], b"IHDR");
    assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 2);
}

/// 4×4 PSMCT32 texture at TBP0 0x3000 (TBW 1): red = 10 × (4 y + x), alpha 0x80.
const TBP: u64 = 0x3000;
fn texture(gs: &mut Gs) {
    for y in 0..4 {
        for x in 0..4 {
            let a = mem::addr(mem::PSMCT32, TBP as u32 * 64, 1, x, y).unwrap();
            gs.vram[a] = 0x8000_0000 | (10 * (4 * y + x));
        }
    }
}
fn texel(x: u32, y: u32) -> u32 {
    0x8000_0000 | (10 * (4 * y + x))
}
/// TEX0: PSMCT32 4×4 at TBP, TCC = 1, the given TFX.
fn tex0(tfx: u64) -> u64 {
    TBP | 1 << 14 | 2 << 26 | 2 << 30 | 1 << 34 | tfx << 35
}
fn uv(u: u64, v: u64) -> u64 {
    (u << 4) | (v << 4) << 16
}
const TME: u64 = 1 << 4;
const ABE: u64 = 1 << 6;
const FST: u64 = 1 << 8;

#[test]
fn textured_sprite_decal_repeat_and_clamp() {
    let mut gs = Gs::default();
    setup(&mut gs);
    texture(&mut gs);
    feed(
        &mut gs,
        &ad(&[
            (reg::TEX0_1, tex0(1)), // DECAL
            (reg::CLAMP_1, 0),      // REPEAT
            (reg::PRIM, 6 | TME | FST),
            (reg::UV, uv(0, 0)),
            (reg::XYZ2, xyz(10, 10)),
            (reg::UV, uv(8, 4)),
            (reg::XYZ2, xyz(18, 14)),
        ]),
    );
    for j in 0..4 {
        for i in 0..8 {
            assert_eq!(px(&gs, 10 + i, 10 + j), texel(i % 4, j), "({i},{j})");
        }
    }
    assert_eq!(gs.unsupported.textured_prims, 0);
    // CLAMP: texels beyond the edge repeat the last column.
    feed(
        &mut gs,
        &ad(&[
            (reg::CLAMP_1, 1 | 1 << 2),
            (reg::PRIM, 6 | TME | FST),
            (reg::UV, uv(0, 0)),
            (reg::XYZ2, xyz(30, 10)),
            (reg::UV, uv(8, 4)),
            (reg::XYZ2, xyz(38, 14)),
        ]),
    );
    assert_eq!(px(&gs, 33, 11), texel(3, 1));
    assert_eq!(px(&gs, 37, 11), texel(3, 1));
}

#[test]
fn modulate_halves_with_colour_0x40() {
    let mut gs = Gs::default();
    setup(&mut gs);
    texture(&mut gs);
    feed(
        &mut gs,
        &ad(&[
            (reg::TEX0_1, tex0(0)), // MODULATE
            (reg::PRIM, 6 | TME | FST),
            (reg::RGBAQ, 0x8040_4040),
            (reg::UV, uv(0, 0)),
            (reg::XYZ2, xyz(0, 0)),
            (reg::UV, uv(4, 4)),
            (reg::XYZ2, xyz(4, 4)),
        ]),
    );
    // red: t × 0x40 >> 7 = t / 2; alpha: 0x80 × 0x80 >> 7 = 0x80.
    assert_eq!(px(&gs, 3, 2), 0x8000_0000 | ((10 * 11) / 2));
}

/// Two STQ triangles covering a 16×16 quad map the 4×4 texture 4:1; with
/// q = 2 and doubled s, t (the perspective divide) the image is the same.
#[test]
fn stq_triangles_divide_by_q() {
    for q in [1.0f32, 2.0] {
        let mut gs = Gs::default();
        setup(&mut gs);
        texture(&mut gs);
        let st = |s: f32, t: f32| ((s * q).to_bits() as u64) | ((t * q).to_bits() as u64) << 32;
        let rgbaq = 0x8080_8080u64 | (q.to_bits() as u64) << 32;
        let mut w = vec![(reg::TEX0_1, tex0(1)), (reg::PRIM, 3 | TME)];
        for (x, y) in [(0, 0), (16, 0), (0, 16), (16, 0), (16, 16), (0, 16)] {
            w.push((reg::ST, st(x as f32 / 16.0, y as f32 / 16.0)));
            w.push((reg::RGBAQ, rgbaq));
            w.push((reg::XYZ2, xyz(x, y)));
        }
        feed(&mut gs, &ad(&w));
        for y in 0..16 {
            for x in 0..16 {
                assert_eq!(px(&gs, x, y), texel(x / 4, y / 4), "q {q} ({x},{y})");
            }
        }
    }
}

/// Blend `(Cs - Cd) × As >> 7 + Cd` with As = 0x40 over red.
#[test]
fn alpha_blending_mixes_with_the_frame_buffer() {
    let mut gs = Gs::default();
    setup(&mut gs);
    feed(
        &mut gs,
        &ad(&[
            (reg::PRIM, 6),
            (reg::RGBAQ, 0x0000_00FF),
            (reg::XYZ2, xyz(0, 0)),
            (reg::XYZ2, xyz(4, 4)),
            (reg::ALPHA_1, 1 << 2 | 1 << 6), // A = Cs, B = Cd, C = As, D = Cd
            (reg::PRIM, 6 | ABE),
            (reg::RGBAQ, 0x40FF_0000),
            (reg::XYZ2, xyz(0, 0)),
            (reg::XYZ2, xyz(4, 4)),
        ]),
    );
    // red: (0 - 255) × 64 >> 7 + 255 = 127; blue: 255 × 64 >> 7 = 127; alpha = As.
    assert_eq!(px(&gs, 1, 1), 0x407F_007F);
    assert_eq!(gs.unsupported.alpha_blended_prims, 0);
}

/// TEST: ZTE on with `ztst`; ZBUF at ZBP 100, PSMZ32, ZMSK `zmsk`.
fn depth(ztst: u64, zmsk: bool) -> Vec<(u8, u64)> {
    vec![
        (reg::TEST_1, 1 << 16 | ztst << 17),
        (reg::ZBUF_1, 100 | (zmsk as u64) << 32),
    ]
}
fn xyzz(x: u64, y: u64, z: u64) -> u64 {
    xyz(x, y) | z << 32
}
fn sprite_z(c: u64, z: u64) -> Vec<(u8, u64)> {
    vec![
        (reg::PRIM, 6),
        (reg::RGBAQ, c),
        (reg::XYZ2, xyzz(0, 0, z)),
        (reg::XYZ2, xyzz(8, 8, z)),
    ]
}

#[test]
fn depth_test_gequal_and_z_mask() {
    let mut gs = Gs::default();
    setup(&mut gs);
    let mut w = depth(2, false); // GEQUAL
    w.extend(sprite_z(0xFF, 100)); // red z 100
    w.extend(sprite_z(0xFF_0000, 50)); // blue z 50: hidden
    feed(&mut gs, &ad(&w));
    assert_eq!(px(&gs, 3, 3), 0xFF);
    let mut w = sprite_z(0xFF00, 200); // green: in front
    w.extend(depth(2, true)); // Z writes off
    w.extend(sprite_z(0xFFFF, 300)); // yellow drawn, z stays 200
    w.extend(sprite_z(0xFF_FF00, 250)); // cyan passes (250 ≥ 200)
    feed(&mut gs, &ad(&w));
    assert_eq!(px(&gs, 3, 3), 0xFF_FF00);
    let z = gs.vram[mem::addr(mem::PSMZ32, 100 * 2048, 10, 3, 3).unwrap()];
    assert_eq!(z, 200);
    // GREATER rejects equal depth; NEVER draws nothing.
    let mut w = depth(3, false);
    w.extend(sprite_z(0x1, 200));
    w.extend(depth(0, false));
    w.extend(sprite_z(0x2, 1000));
    feed(&mut gs, &ad(&w));
    assert_eq!(px(&gs, 3, 3), 0xFF_FF00);
    // GEQUAL accepts equal depth.
    let mut w = depth(2, false);
    w.extend(sprite_z(0x3, 200));
    feed(&mut gs, &ad(&w));
    assert_eq!(px(&gs, 3, 3), 0x3);
}

/// A triangle whose depth grows from 0 (left) to 1600 (right), then a
/// sprite at z 800 with GEQUAL: it covers only the left half.
#[test]
fn depth_is_interpolated_across_triangles() {
    let mut gs = Gs::default();
    setup(&mut gs);
    let mut w = depth(1, false); // ALWAYS: just write Z
    w.extend([
        (reg::PRIM, 3),
        (reg::RGBAQ, 0xFF),
        (reg::XYZ2, xyzz(0, 0, 0)),
        (reg::XYZ2, xyzz(16, 0, 1600)),
        (reg::XYZ2, xyzz(0, 16, 0)),
        (reg::XYZ2, xyzz(16, 0, 1600)),
        (reg::XYZ2, xyzz(16, 16, 1600)),
        (reg::XYZ2, xyzz(0, 16, 0)),
    ]);
    w.extend(depth(2, false));
    w.extend([
        (reg::PRIM, 6),
        (reg::RGBAQ, 0xFF00),
        (reg::XYZ2, xyzz(0, 0, 800)),
        (reg::XYZ2, xyzz(16, 16, 800)),
    ]);
    feed(&mut gs, &ad(&w));
    assert_eq!(px(&gs, 2, 8), 0xFF00); // z ≈ 200 ≤ 800
    assert_eq!(px(&gs, 13, 8), 0xFF); // z ≈ 1300 > 800
                                      // Inside each triangle, away from the vertex depths.
    assert_eq!(px(&gs, 9, 2), 0xFF, "first triangle, z ≈ 950");
    assert_eq!(px(&gs, 6, 13), 0xFF00, "second triangle, z ≈ 650");
}

#[test]
fn alpha_test_keeps_failing_pixels_out() {
    let mut gs = Gs::default();
    setup(&mut gs);
    // ATE, ATST GEQUAL (5), AREF 0x40, AFAIL KEEP.
    let test = 1 | 5 << 1 | 0x40 << 4;
    let mut w = vec![(reg::TEST_1, test)];
    w.extend(sprite_z(0x2000_00FF, 0)); // alpha 0x20 < 0x40: dropped
    feed(&mut gs, &ad(&w));
    assert_eq!(px(&gs, 3, 3), 0);
    let mut w = sprite_z(0x8000_00FF, 0);
    w.push((reg::TEST_1, test | 3 << 12)); // AFAIL RGB_ONLY
    w.extend(sprite_z(0x1000_FF00, 0));
    feed(&mut gs, &ad(&w));
    assert_eq!(px(&gs, 3, 3), 0x8000_FF00, "RGB written, alpha kept");
}
