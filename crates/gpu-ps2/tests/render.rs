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
