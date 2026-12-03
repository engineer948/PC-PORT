// SPDX-License-Identifier: GPL-3.0-or-later
//! 16-bit frame / Z buffers, indexed (CLUT) textures and CLUT loads (D47).
//! Expected values are worked out by hand from the register descriptions;
//! all data goes in through GIF packets (IMAGE transfers + A+D writes).

use pc_port_gpu_ps2::{mem, reg, Gs};

fn q(lo: u64, hi: u64) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&lo.to_le_bytes());
    b[8..].copy_from_slice(&hi.to_le_bytes());
    b
}
fn tag(nloop: u64, flg: u64, nreg: u64, regs: u64) -> [u8; 16] {
    q(nloop | 1 << 15 | flg << 58 | nreg << 60, regs)
}
fn ad(gs: &mut Gs, writes: &[(u8, u64)]) {
    gs.gif_qword(&tag(writes.len() as u64, 0, 1, 0xE));
    for &(r, d) in writes {
        gs.gif_qword(&q(d, r as u64));
    }
}

/// Host → local transfer of `bytes` (padded to whole qwords).
fn upload(gs: &mut Gs, dbp: u64, dbw: u64, psm: u64, w: u64, h: u64, bytes: &[u8]) {
    ad(
        gs,
        &[
            (reg::BITBLTBUF, dbp << 32 | dbw << 48 | psm << 56),
            (reg::TRXPOS, 0),
            (reg::TRXREG, w | h << 32),
            (reg::TRXDIR, 0),
        ],
    );
    let n = bytes.len().div_ceil(16);
    gs.gif_qword(&tag(n as u64, 2, 0, 0));
    for c in bytes.chunks(16) {
        let mut b = [0u8; 16];
        b[..c.len()].copy_from_slice(c);
        gs.gif_qword(&b);
    }
}

/// 64×32 frame at FBP 0 (FBW 1) in `psm`, full scissor.
fn setup(gs: &mut Gs, psm: u64) {
    ad(
        gs,
        &[
            (reg::FRAME_1, 1 << 16 | psm << 24),
            (reg::SCISSOR_1, 63 << 16 | 31 << 48),
            (reg::XYOFFSET_1, 0),
        ],
    );
}
fn xyz(x: u64, y: u64) -> u64 {
    (x << 4) | (y << 4) << 16
}
fn uv(u: u64, v: u64) -> u64 {
    (u << 4) | (v << 4) << 16
}
fn frame32(gs: &Gs, x: u32, y: u32) -> u32 {
    gs.vram[mem::addr(mem::PSMCT32, 0, 1, x, y).unwrap()]
}

/// Decal-textured sprite (0,0)-(w,1) with texels (0,0)-(w,1).
fn draw_row(gs: &mut Gs, w: u64) {
    ad(
        gs,
        &[
            (reg::PRIM, 6 | 1 << 4 | 1 << 8), // sprite, TME, FST
            (reg::UV, uv(0, 0)),
            (reg::XYZ2, xyz(0, 0)),
            (reg::UV, uv(w, 1)),
            (reg::XYZ2, xyz(w, 1)),
        ],
    );
}

const TBP: u64 = 0x1000;
const CBP: u64 = 0x2000;

/// TEX0 for an indexed texture 2^tw × 1, TCC, DECAL, CLUT at `cbp`.
fn tex0(psm: u64, tw: u64, cbp: u64, cpsm: u64, csa: u64, cld: u64) -> u64 {
    TBP | 2 << 14
        | psm << 20
        | tw << 26
        | 1 << 34
        | 1 << 35
        | cbp << 37
        | cpsm << 51
        | csa << 56
        | cld << 61
}

/// 256 CT32 CLUT colours in memory order: position p holds 0x8000_0000 | p.
fn upload_clut32(gs: &mut Gs, cbp: u64, add: u32) {
    let bytes: Vec<u8> = (0..256u32)
        .flat_map(|p| (0x8000_0000 | (p + add)).to_le_bytes())
        .collect();
    upload(gs, cbp, 1, 0, 16, 16, &bytes);
}

#[test]
fn psmt8_texture_reads_the_swizzled_clut() {
    let mut gs = Gs::default();
    setup(&mut gs, 0);
    upload_clut32(&mut gs, CBP, 0);
    // 16×1 PSMT8 texture: texel x has index 17 x.
    let idx: Vec<u8> = (0..16u8).map(|x| x.wrapping_mul(17)).collect();
    upload(&mut gs, TBP, 2, 0x13, 16, 1, &idx);
    ad(&mut gs, &[(reg::TEX0_1, tex0(0x13, 4, CBP, 0, 0, 1))]);
    draw_row(&mut gs, 16);
    // Entry i sits at memory position i with bits 3 and 4 swapped:
    // 17 = 0b10001 → 9; 34 = 0b100010 → 34; 51 = 0b110011 → 43; 255 → 255.
    assert_eq!(frame32(&gs, 0, 0), 0x8000_0000);
    assert_eq!(frame32(&gs, 1, 0), 0x8000_0009);
    assert_eq!(frame32(&gs, 2, 0), 0x8000_0022);
    assert_eq!(frame32(&gs, 3, 0), 0x8000_002B);
    assert_eq!(frame32(&gs, 15, 0), 0x8000_00FF);
    assert_eq!(gs.unsupported.textured_prims, 0);
}

#[test]
fn psmt4_texture_with_16_bit_clut_and_csa() {
    let mut gs = Gs::default();
    setup(&mut gs, 0);
    // 8×2 PSMCT16 CLUT: entry i = red i (5-bit), A bit set for odd i.
    let clut: Vec<u8> = (0..16u16)
        .flat_map(|i| (i | (i & 1) << 15).to_le_bytes())
        .collect();
    upload(&mut gs, CBP, 1, 0x02, 8, 2, &clut);
    // 4×1 PSMT4 texture, indices 0, 1, 9, 15 (low nibble first).
    upload(&mut gs, TBP, 2, 0x14, 4, 1, &[0x10, 0xF9]);
    ad(
        &mut gs,
        &[
            (reg::TEXA, 0x30 | 0x7F << 32), // TA0 0x30, TA1 0x7F
            (reg::TEX0_1, tex0(0x14, 2, CBP, 0x02, 3, 1)),
        ],
    );
    draw_row(&mut gs, 4);
    let want = |i: u32, a: u32| a << 24 | i << 3;
    assert_eq!(frame32(&gs, 0, 0), want(0, 0x30));
    assert_eq!(frame32(&gs, 1, 0), want(1, 0x7F));
    assert_eq!(frame32(&gs, 2, 0), want(9, 0x7F));
    assert_eq!(frame32(&gs, 3, 0), want(15, 0x7F));
    // CSA 3 → the 16 entries were stored at 48..63.
    assert_eq!(gs.clut[48 + 9], 9 | 1 << 15);
    assert_eq!(gs.clut[9], 0);
}

#[test]
fn clut_load_conditions_and_tex2() {
    let mut gs = Gs::default();
    upload_clut32(&mut gs, CBP, 0);
    upload_clut32(&mut gs, CBP + 4, 0x100);
    let t8 = |cbp, cld| tex0(0x13, 4, cbp, 0, 0, cld);
    ad(&mut gs, &[(reg::TEX0_1, t8(CBP, 2))]); // load, CBP0 = CBP
    assert_eq!(gs.clut[1], 0x8000_0001);
    // Memory changes; CLD 4 with the same CBP does not reload, CLD 0 never.
    upload_clut32(&mut gs, CBP, 0x200);
    ad(
        &mut gs,
        &[(reg::TEX0_1, t8(CBP, 4)), (reg::TEX0_2, t8(CBP, 0))],
    );
    assert_eq!(gs.clut[1], 0x8000_0001);
    // CLD 4 with another CBP reloads (and remembers it).
    ad(&mut gs, &[(reg::TEX0_1, t8(CBP + 4, 4))]);
    assert_eq!(gs.clut[1], 0x8000_0101);
    // TEX2 switches the CLUT fields of TEX0_2 and loads (CLD 1).
    ad(&mut gs, &[(reg::TEX2_2, 0x13 << 20 | CBP << 37 | 1 << 61)]);
    assert_eq!(gs.clut[1], 0x8000_0201);
    assert_eq!(gs.regs[reg::TEX0_2 as usize] >> 37 & 0x3FFF, CBP);
    // A direct-colour texture never loads; CSM2 is counted, not loaded.
    ad(&mut gs, &[(reg::TEX0_1, (CBP + 4) << 37 | 1 << 61)]);
    assert_eq!(gs.clut[1], 0x8000_0201);
    ad(&mut gs, &[(reg::TEX0_1, t8(CBP + 4, 1) | 1 << 55)]);
    assert_eq!(gs.clut[1], 0x8000_0201);
    assert_eq!(gs.unsupported.clut_csm2, 1);
}

#[test]
fn sixteen_bit_frame_mask_blend_and_snapshot() {
    let mut gs = Gs::default();
    setup(&mut gs, 0x0A); // PSMCT16S
    let l = |x, y| mem::locate(mem::PSMCT16S, 0, 1, x, y).unwrap();
    ad(
        &mut gs,
        &[
            (reg::PRIM, 6),
            (reg::RGBAQ, 0x8040_0880), // r 80, g 08, b 40, a 80
            (reg::XYZ2, xyz(2, 2)),
            (reg::XYZ2, xyz(4, 4)),
        ],
    );
    let v = 0x10 | 1 << 5 | 0x08 << 10 | 1 << 15;
    assert_eq!(mem::read(&gs.vram, l(3, 3)), v);
    assert_eq!(mem::read(&gs.vram, l(4, 3)), 0);
    // FBMSK on green and alpha: only red/blue change; blend: Cs·As + Cd
    // with As = 0x40 → half red/blue added to the old values.
    ad(
        &mut gs,
        &[
            (reg::FRAME_1, 1 << 16 | 0x0A << 24 | 0x8000_FF00 << 32),
            (reg::ALPHA_1, 2 << 2 | 1 << 6), // (Cs - 0) × As >> 7 + Cd
            (reg::PRIM, 6 | 1 << 6),
            (reg::RGBAQ, 0x4000_0000 | 0x20 << 16 | 0xFF << 8 | 0x10),
            (reg::XYZ2, xyz(3, 3)),
            (reg::XYZ2, xyz(4, 4)),
        ],
    );
    // Destination expands to r 80 b 40; red 0x10/2 + 80 = 88, blue
    // 0x20/2 + 40 = 50; green and the A bit are masked.
    assert_eq!(
        mem::read(&gs.vram, l(3, 3)),
        0x11 | 1 << 5 | 0x0A << 10 | 1 << 15
    );
    assert_eq!(mem::read(&gs.vram, l(2, 2)), v);
    // Snapshot of a PSMCT16S display buffer.
    let dispfb = 1 << 9 | 0x0A << 15;
    let display = 63u64 << 32 | 31u64 << 44;
    let f = gs.snapshot(1, [dispfb, 0], [display, 0]).unwrap();
    let o = ((3 * 64 + 3) * 4) as usize;
    assert_eq!(&f.rgba[o..o + 4], &[0x88, 0x08, 0x50, 255]);
}

#[test]
fn z16_saturates_and_tests() {
    let mut gs = Gs::default();
    setup(&mut gs, 0);
    let sprite = |c: u64, z: u64| {
        [
            (reg::PRIM, 6),
            (reg::RGBAQ, c),
            (reg::XYZ2, xyz(0, 0) | z << 32),
            (reg::XYZ2, xyz(4, 4) | z << 32),
        ]
    };
    // ZBUF at ZBP 10, PSMZ16 (2); GEQUAL.
    ad(
        &mut gs,
        &[
            (reg::TEST_1, 1 << 16 | 2 << 17),
            (reg::ZBUF_1, 10 | 2 << 24),
        ],
    );
    ad(&mut gs, &sprite(0xFF, 0x12345)); // saturates to 0xFFFF
    let zl = mem::locate(mem::PSMZ16, 10 * 2048, 1, 1, 1).unwrap();
    assert_eq!(mem::read(&gs.vram, zl), 0xFFFF);
    // Its neighbour in the same word (x + 8) is untouched.
    let zn = mem::locate(mem::PSMZ16, 10 * 2048, 1, 9, 1).unwrap();
    assert_eq!((zn.word, mem::read(&gs.vram, zn)), (zl.word, 0));
    ad(&mut gs, &sprite(0xFF00, 0xFFFE)); // fails GEQUAL
    assert_eq!(frame32(&gs, 1, 1), 0xFF);
    ad(&mut gs, &sprite(0xFF00, 0x2_0000)); // saturates, passes (equal)
    assert_eq!(frame32(&gs, 1, 1), 0xFF00);
    assert_eq!(gs.unsupported.depth_tested_prims, 0);
}

/// Raw pixel value at (x, y) of a buffer.
fn get(gs: &Gs, psm: u8, bp: u32, bw: u32, x: u32, y: u32) -> u32 {
    mem::read(&gs.vram, mem::locate(psm, bp * 64, bw, x, y).unwrap())
}

/// Local → local transfer (TRXDIR 2, D48).
fn copy(gs: &mut Gs, src: (u64, u64, u64), dst: (u64, u64, u64), pos: [u64; 5], w: u64, h: u64) {
    let [ssax, ssay, dsax, dsay, dir] = pos;
    ad(
        gs,
        &[
            (
                reg::BITBLTBUF,
                src.0 | src.1 << 16 | src.2 << 24 | dst.0 << 32 | dst.1 << 48 | dst.2 << 56,
            ),
            (
                reg::TRXPOS,
                ssax | ssay << 16 | dsax << 32 | dsay << 48 | dir << 59,
            ),
            (reg::TRXREG, w | h << 32),
            (reg::TRXDIR, 2),
        ],
    );
}

#[test]
fn local_copy_moves_a_rectangle_between_buffers() {
    let mut gs = Gs::default();
    let px: Vec<u8> = (0..8u32)
        .flat_map(|i| (0x1100_0000 * i + i).to_le_bytes())
        .collect();
    upload(&mut gs, 0x100, 1, mem::PSMCT32 as u64, 4, 2, &px);
    let c32 = mem::PSMCT32 as u64;
    copy(
        &mut gs,
        (0x100, 1, c32),
        (0x200, 2, c32),
        [0, 0, 70, 5, 0],
        4,
        2,
    );
    for y in 0..2 {
        for x in 0..4 {
            let i = 4 * y + x;
            let want = 0x1100_0000 * i + i;
            assert_eq!(get(&gs, mem::PSMCT32, 0x200, 2, 70 + x, 5 + y), want);
        }
    }
    // Neighbours untouched, source unchanged.
    assert_eq!(get(&gs, mem::PSMCT32, 0x200, 2, 74, 5), 0);
    assert_eq!(get(&gs, mem::PSMCT32, 0x100, 1, 3, 1), 0x1100_0000 * 7 + 7);
    assert_eq!(gs.unsupported.mixed_size_copies, 0);
}

/// Shifting a row one pixel right inside one buffer: starting at the right
/// (DIR 2) moves it, starting at the left (DIR 0) smears the first pixel.
#[test]
fn local_copy_order_follows_dir() {
    let c32 = mem::PSMCT32 as u64;
    let row: Vec<u8> = [1u32, 2, 3, 4]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    for (dir, want) in [(2, [1, 1, 2, 3, 4]), (0, [1, 1, 1, 1, 1])] {
        let mut gs = Gs::default();
        upload(&mut gs, 0x100, 1, c32, 4, 1, &row);
        copy(
            &mut gs,
            (0x100, 1, c32),
            (0x100, 1, c32),
            [0, 0, 1, 0, dir],
            4,
            1,
        );
        let got: Vec<u32> = (0..5)
            .map(|x| get(&gs, mem::PSMCT32, 0x100, 1, x, 0))
            .collect();
        assert_eq!(got, want, "DIR {dir}");
    }
    // Bottom-up (DIR 1) for a column shifted down.
    let mut gs = Gs::default();
    let col: Vec<u8> = [5u32, 6, 7].iter().flat_map(|v| v.to_le_bytes()).collect();
    upload(&mut gs, 0x100, 1, c32, 1, 3, &col);
    copy(
        &mut gs,
        (0x100, 1, c32),
        (0x100, 1, c32),
        [0, 0, 0, 1, 1],
        1,
        3,
    );
    let got: Vec<u32> = (0..4)
        .map(|y| get(&gs, mem::PSMCT32, 0x100, 1, 0, y))
        .collect();
    assert_eq!(got, [5, 5, 6, 7]);
}

/// 4-bit indices keep their nibble neighbours; PSMCT24 keeps the
/// destination's upper byte; copies between pixel sizes are reported.
#[test]
fn local_copy_of_4_bit_and_24_bit_pixels() {
    let mut gs = Gs::default();
    let t4 = mem::PSMT4 as u64;
    // 4×1 indices 1, 2, 3, 4 (low nibble first).
    upload(&mut gs, 0x100, 2, t4, 4, 1, &[0x21, 0x43]);
    upload(&mut gs, 0x200, 2, t4, 4, 1, &[0xFF, 0xFF]);
    copy(
        &mut gs,
        (0x100, 2, t4),
        (0x200, 2, t4),
        [1, 0, 1, 0, 0],
        2,
        1,
    );
    let got: Vec<u32> = (0..4)
        .map(|x| get(&gs, mem::PSMT4, 0x200, 2, x, 0))
        .collect();
    assert_eq!(got, [0xF, 2, 3, 0xF]);

    let c24 = mem::PSMCT24 as u64;
    let c32 = mem::PSMCT32 as u64;
    upload(&mut gs, 0x300, 1, c32, 1, 1, &0xAA00_0000u32.to_le_bytes());
    upload(&mut gs, 0x400, 1, c24, 1, 1, &[0x11, 0x22, 0x33]);
    copy(
        &mut gs,
        (0x400, 1, c24),
        (0x300, 1, c24),
        [0, 0, 0, 0, 0],
        1,
        1,
    );
    assert_eq!(get(&gs, mem::PSMCT32, 0x300, 1, 0, 0), 0xAA33_2211);
    assert_eq!(gs.unsupported.mixed_size_copies, 0);
    copy(
        &mut gs,
        (0x400, 1, c24),
        (0x300, 1, mem::PSMCT16 as u64),
        [0; 5],
        1,
        1,
    );
    assert_eq!(gs.unsupported.mixed_size_copies, 1);
}
