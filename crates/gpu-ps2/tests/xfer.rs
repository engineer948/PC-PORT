// SPDX-License-Identifier: GPL-3.0-or-later
//! Op-stream recording (D72) and the `xfer` free functions: recording of
//! uploads / copies / CLUT loads, the replay property (replaying the ops over
//! the start VRAM reproduces the renderer's VRAM and CLUT) and known values
//! worked out by hand from the layout / CLUT documentation.

use pc_port_gpu_ps2::{mem, reg, xfer, Gs, GsOp, MAX_RECORD};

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

// Register builders.
fn blt(sbp: u64, sbw: u64, spsm: u64, dbp: u64, dbw: u64, dpsm: u64) -> u64 {
    sbp | sbw << 16 | spsm << 24 | dbp << 32 | dbw << 48 | dpsm << 56
}
fn pos(sx: u64, sy: u64, dx: u64, dy: u64, dir: u64) -> u64 {
    sx | sy << 16 | dx << 32 | dy << 48 | dir << 59
}
fn trxreg(w: u64, h: u64) -> u64 {
    w | h << 32
}

/// Sets up a host→local transfer (all registers + TRXDIR 0).
fn start_upload(gs: &mut Gs, b: u64, p: u64, rr: u64) {
    feed(
        gs,
        &ad(&[
            (reg::BITBLTBUF, b),
            (reg::TRXPOS, p),
            (reg::TRXREG, rr),
            (reg::TRXDIR, 0),
        ]),
    );
}

/// One IMAGE packet carrying `bytes` (padded with zeros to whole qwords).
fn image_packet(gs: &mut Gs, bytes: &[u8]) {
    let n = bytes.len().div_ceil(16);
    gs.gif_qword(&tag(n as u64, 2, 0, 0));
    for c in bytes.chunks(16) {
        let mut x = [0u8; 16];
        x[..c.len()].copy_from_slice(c);
        gs.gif_qword(&x);
    }
}

fn recording() -> Gs {
    let mut gs = Gs::default();
    gs.record = Some(vec![]);
    gs
}

fn ops(gs: &Gs) -> &[GsOp] {
    gs.record.as_deref().unwrap()
}

// ---------------------------------------------------------------- recording

#[test]
fn psmct32_upload_is_one_merged_op() {
    let mut gs = recording();
    // 8×4 pixels = 32 px = 8 qwords.
    let b = blt(0, 0, 0, 0, 1, mem::PSMCT32 as u64);
    let (p, rr) = (pos(0, 0, 0, 0, 0), trxreg(8, 4));
    start_upload(&mut gs, b, p, rr);
    let bytes: Vec<u8> = (1..=32u32).flat_map(|v| v.to_le_bytes()).collect();
    image_packet(&mut gs, &bytes);
    let want: Vec<u32> = (1..=32).collect();
    assert_eq!(
        ops(&gs),
        &[GsOp::Image {
            blt: b,
            pos: p,
            rr,
            first: 0,
            px: want
        }]
    );
}

#[test]
fn psmct24_pixels_straddle_qwords_in_one_op() {
    let mut gs = recording();
    // 4×4 = 16 px × 3 bytes = 48 bytes = exactly 3 qwords; qword 0 holds 5
    // pixels + 1 byte of the 6th.
    let b = blt(0, 0, 0, 0, 1, mem::PSMCT24 as u64);
    let (p, rr) = (pos(0, 0, 0, 0, 0), trxreg(4, 4));
    start_upload(&mut gs, b, p, rr);
    // pixel i = bytes (i, 0x10 + i, 0x20 + i) little-endian.
    let bytes: Vec<u8> = (0..16u8).flat_map(|i| [i, 0x10 + i, 0x20 + i]).collect();
    // One qword per packet: the transfer continues across packets.
    for c in bytes.chunks(16) {
        image_packet(&mut gs, c);
    }
    let want: Vec<u32> = (0..16u32)
        .map(|i| (0x20 + i) << 16 | (0x10 + i) << 8 | i)
        .collect();
    let o = ops(&gs);
    assert_eq!(o.len(), 1, "{o:?}");
    let GsOp::Image { first, px, .. } = &o[0] else {
        panic!("{o:?}")
    };
    assert_eq!((*first, px.len()), (0, 16));
    assert_eq!(px, &want);
    // And the memory holds them (PSMCT24: low 24 bits of the pixel word).
    for i in 0..16u32 {
        let l = mem::locate(mem::PSMCT24, 0, 1, i % 4, i / 4).unwrap();
        assert_eq!(mem::read(&gs.vram, l), want[i as usize]);
    }
}

#[test]
fn psmt4_upload_splits_bytes_into_nibbles_low_first() {
    let mut gs = recording();
    // 32×2 = 64 px = 32 bytes = 2 qwords.
    let b = blt(0, 2, 0, 0, 2, mem::PSMT4 as u64);
    let (p, rr) = (pos(0, 0, 0, 0, 0), trxreg(32, 2));
    start_upload(&mut gs, b, p, rr);
    // byte k = (px 2k+1) << 4 | (px 2k) with px j = j & 0xF.
    let bytes: Vec<u8> = (0..32u32)
        .map(|k| ((((2 * k + 1) & 0xF) << 4) | ((2 * k) & 0xF)) as u8)
        .collect();
    image_packet(&mut gs, &bytes);
    let o = ops(&gs);
    assert_eq!(o.len(), 1);
    let GsOp::Image { px, .. } = &o[0] else {
        panic!()
    };
    assert_eq!(px.len(), 64);
    assert!(px.iter().enumerate().all(|(j, &v)| v == j as u32 & 0xF));
    // Pixel (x, 0) read back from memory.
    for x in 0..32u32 {
        let l = mem::locate(mem::PSMT4, 0, 2, x, 0).unwrap();
        assert_eq!(mem::read(&gs.vram, l), x & 0xF, "x={x}");
    }
}

#[test]
fn a_new_trxdir_starts_a_new_op_and_copy_and_clut_are_recorded() {
    let mut gs = recording();
    let b = blt(0, 1, 0, 0, 1, 0);
    let (p, rr) = (pos(0, 0, 0, 0, 0), trxreg(4, 1));
    let data: Vec<u8> = (0..4u32).flat_map(|v| (v + 7).to_le_bytes()).collect();
    start_upload(&mut gs, b, p, rr);
    image_packet(&mut gs, &data);
    // Same registers, new TRXDIR write: a second op starting at pixel 0.
    start_upload(&mut gs, b, p, rr);
    image_packet(&mut gs, &data);
    assert_eq!(ops(&gs).len(), 2);
    for op in ops(&gs) {
        assert!(matches!(op, GsOp::Image { first: 0, px, .. } if px.len() == 4));
    }
    // Local copy → Copy op with the registers as set.
    let cb = blt(0, 1, 0, 0, 1, 0);
    let cp = pos(0, 0, 8, 0, 0);
    let crr = trxreg(4, 1);
    feed(
        &mut gs,
        &ad(&[
            (reg::BITBLTBUF, cb),
            (reg::TRXPOS, cp),
            (reg::TRXREG, crr),
            (reg::TRXDIR, 2),
        ]),
    );
    assert_eq!(
        ops(&gs)[2],
        GsOp::Copy {
            blt: cb,
            pos: cp,
            rr: crr
        }
    );
    assert_eq!(ops(&gs).len(), 3);
    // Host→local with an unknown destination format records nothing.
    start_upload(&mut gs, blt(0, 1, 0, 0, 1, 0x3F), p, rr);
    image_packet(&mut gs, &data);
    assert_eq!(ops(&gs).len(), 3);
}

/// TEX0 with a CLUT load: PSM, CBP, CPSM, CSM, CSA, CLD.
fn tex0(psm: u64, cbp: u64, cpsm: u64, csm: u64, csa: u64, cld: u64) -> u64 {
    psm << 20 | cbp << 37 | cpsm << 51 | csm << 55 | csa << 56 | cld << 61
}

fn clut_ops(gs: &Gs) -> usize {
    ops(gs)
        .iter()
        .filter(|o| matches!(o, GsOp::Clut { .. }))
        .count()
}

#[test]
fn clut_loads_are_recorded_only_when_they_happen() {
    let t4 = mem::PSMT4 as u64;
    let t8 = mem::PSMT8 as u64;
    let mut gs = recording();
    // CLD 0: no load.
    gs.write_reg(reg::TEX0_1, tex0(t4, 5, 0, 0, 0, 0));
    assert_eq!(clut_ops(&gs), 0);
    // CLD 1: load.
    let t = tex0(t4, 5, 0, 0, 0, 1);
    gs.write_reg(reg::TEX0_1, t);
    assert_eq!(ops(&gs), &[GsOp::Clut { tex0: t }]);
    // CLD 4: load only when CBP differs from CBP0. First one (CBP0 = 0 → 6) loads,
    // the same CBP again does not.
    gs.write_reg(reg::TEX0_1, tex0(t4, 6, 0, 0, 0, 4));
    assert_eq!(clut_ops(&gs), 2);
    gs.write_reg(reg::TEX0_1, tex0(t4, 6, 0, 0, 0, 4));
    assert_eq!(clut_ops(&gs), 2, "same CBP, CLD 4: no second load");
    // Context 2's TEX0 with CLD 5 uses CBP1 (still 0): CBP 6 differs → loads, again no.
    gs.write_reg(reg::TEX0_2, tex0(t8, 6, 0, 0, 0, 5));
    assert_eq!(clut_ops(&gs), 3);
    gs.write_reg(reg::TEX0_2, tex0(t8, 6, 0, 0, 0, 5));
    assert_eq!(clut_ops(&gs), 3);
    // CSM2 (bit 55): not loaded, not recorded.
    gs.write_reg(reg::TEX0_1, tex0(t4, 5, 0, 1, 0, 1));
    assert_eq!(clut_ops(&gs), 3);
    assert_eq!(gs.unsupported.clut_csm2, 1);
    // Non-indexed texture format: no CLUT load whatever CLD says.
    gs.write_reg(reg::TEX0_1, tex0(mem::PSMCT32 as u64, 5, 0, 0, 0, 1));
    gs.write_reg(reg::TEX0_1, tex0(mem::PSMCT16 as u64, 5, 0, 0, 0, 2));
    assert_eq!(clut_ops(&gs), 3);
    // CLD 2 and 3 always load.
    gs.write_reg(reg::TEX0_1, tex0(t8, 5, 0, 0, 0, 2));
    gs.write_reg(reg::TEX0_1, tex0(t8, 5, 0, 0, 0, 3));
    assert_eq!(clut_ops(&gs), 5);
    // Nothing else was recorded.
    assert_eq!(ops(&gs).len(), 5);
}

#[test]
fn recording_stops_at_max_record() {
    // Pre-filled with cheap ops (no 1M-iteration emulation needed).
    let mut v = Vec::with_capacity(MAX_RECORD);
    v.resize(MAX_RECORD - 2, GsOp::Clut { tex0: 0 });
    let mut gs = Gs::default();
    gs.record = Some(v);
    let t = tex0(mem::PSMT4 as u64, 0, 0, 0, 0, 1);
    for _ in 0..5 {
        gs.write_reg(reg::TEX0_1, t);
    }
    // Transfers are capped the same way.
    let b = blt(0, 0, 0, 0, 1, 0);
    start_upload(&mut gs, b, pos(0, 0, 0, 0, 0), trxreg(4, 1));
    image_packet(&mut gs, &[0; 16]);
    gs.write_reg(reg::TRXDIR, 2);
    assert_eq!(ops(&gs).len(), MAX_RECORD);
    assert_eq!(ops(&gs)[MAX_RECORD - 2], GsOp::Clut { tex0: t });
    assert_eq!(ops(&gs)[MAX_RECORD - 1], GsOp::Clut { tex0: t });
}

// ------------------------------------------------------------ replay property

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[self.below(xs.len() as u64) as usize]
    }
}

const PSMS: [u8; 13] = [
    0x00, 0x01, 0x02, 0x0A, 0x13, 0x14, 0x1B, 0x24, 0x2C, 0x30, 0x31, 0x32, 0x3A,
];

fn random_upload(gs: &mut Gs, r: &mut Rng) {
    let psm = r.pick(&PSMS);
    let bpp = mem::bpp(psm).unwrap() as u64;
    let (w, h) = (1 + r.below(24), 1 + r.below(12));
    let b = blt(0, 0, 0, r.pick(&[0, 1, 2, 32]), 1 + r.below(3), psm as u64);
    let p = pos(0, 0, r.below(40), r.below(20), 0);
    let rr = trxreg(w, h);
    let need = (w * h * bpp).div_ceil(8) as usize;
    // Sometimes a few qwords too many (dropped), sometimes split in two packets.
    let len = need.div_ceil(16) * 16 + 16 * r.below(2) as usize;
    let bytes: Vec<u8> = (0..len).map(|_| r.next() as u8).collect();
    start_upload(gs, b, p, rr);
    if r.below(3) == 0 && len > 16 {
        let cut = 16 * (1 + r.below(len as u64 / 16 - 1) as usize);
        image_packet(gs, &bytes[..cut]);
        image_packet(gs, &bytes[cut..]);
    } else {
        image_packet(gs, &bytes);
    }
}

fn random_copy(gs: &mut Gs, r: &mut Rng) {
    let (sp, dp) = (r.pick(&PSMS), r.pick(&PSMS));
    let b = blt(
        r.pick(&[0, 1, 2, 32]),
        1 + r.below(3),
        sp as u64,
        r.pick(&[0, 1, 2, 32]),
        1 + r.below(3),
        dp as u64,
    );
    let p = pos(
        r.below(30),
        r.below(16),
        r.below(30),
        r.below(16),
        r.below(4),
    );
    feed(
        gs,
        &ad(&[
            (reg::BITBLTBUF, b),
            (reg::TRXPOS, p),
            (reg::TRXREG, trxreg(1 + r.below(16), 1 + r.below(10))),
            (reg::TRXDIR, 2),
        ]),
    );
}

fn random_clut(gs: &mut Gs, r: &mut Rng) {
    let psm = r.pick(&[0x13u64, 0x14, 0x13, 0x14, 0x00, 0x1B, 0x24, 0x2C]);
    let t = tex0(
        psm,
        r.pick(&[0, 1, 2, 3, 16]),
        r.pick(&[0, 0, 2, 0x0A, 1]),
        (r.below(8) == 0) as u64,
        r.below(32),
        r.below(6),
    );
    gs.write_reg(r.pick(&[reg::TEX0_1, reg::TEX0_2]), t);
}

#[test]
fn replaying_transfer_and_clut_ops_reproduces_the_renderer() {
    let (mut n_img, mut n_copy, mut n_clut) = (0, 0, 0);
    for seed in 1..=6u64 {
        let mut r = Rng(seed * 0x9E37_79B9);
        let mut gs = Gs::default();
        for w in gs.vram.iter_mut() {
            *w = r.next() as u32 ^ (r.next() as u32) << 16;
        }
        for c in gs.clut.iter_mut() {
            *c = r.next() as u32;
        }
        let (mut vram, mut clut) = (gs.vram.clone(), gs.clut.clone());
        gs.record = Some(vec![]);
        for _ in 0..80 {
            match r.below(3) {
                0 => random_upload(&mut gs, &mut r),
                1 => random_copy(&mut gs, &mut r),
                _ => random_clut(&mut gs, &mut r),
            }
        }
        for op in gs.record.as_ref().unwrap() {
            match op {
                GsOp::Image {
                    blt,
                    pos,
                    rr,
                    first,
                    px,
                } => {
                    n_img += 1;
                    xfer::image_pixels(&mut vram, *blt, *pos, *rr, *first, px);
                }
                GsOp::Copy { blt, pos, rr } => {
                    n_copy += 1;
                    xfer::local_copy(&mut vram, *blt, *pos, *rr);
                }
                GsOp::Clut { tex0 } => {
                    n_clut += 1;
                    xfer::load_clut(&vram, &mut clut, *tex0);
                }
                GsOp::Draw(_) => panic!("no draws expected"),
            }
        }
        if let Some(i) = (0..vram.len()).find(|&i| vram[i] != gs.vram[i]) {
            panic!(
                "seed {seed}: VRAM differs at word {i:#x}: replay {:#x} gs {:#x}",
                vram[i], gs.vram[i]
            );
        }
        assert_eq!(clut, gs.clut, "seed {seed}: CLUT differs");
    }
    assert!(
        n_img > 20 && n_copy > 20 && n_clut > 20,
        "{n_img} {n_copy} {n_clut}"
    );
}

// ------------------------------------------------------------- known values

fn put(vram: &mut [u32], psm: u8, base: u32, bw: u32, x: u32, y: u32, v: u32) {
    mem::write(vram, mem::locate(psm, base, bw, x, y).unwrap(), v, 0);
}
fn get(vram: &[u32], psm: u8, base: u32, bw: u32, x: u32, y: u32) -> u32 {
    mem::read(vram, mem::locate(psm, base, bw, x, y).unwrap())
}

#[test]
fn image_pixels_known_values_psmct32() {
    let mut v = vec![0u32; mem::VRAM_WORDS];
    // 4×2 rectangle at (3, 2), DBP 0, DBW 1.
    let b = blt(0, 0, 0, 0, 1, 0);
    let (p, rr) = (pos(0, 0, 3, 2, 0), trxreg(4, 2));
    let px: Vec<u32> = (10..18).collect();
    assert_eq!(xfer::image_pixels(&mut v, b, p, rr, 0, &px), 8);
    for i in 0..8u32 {
        assert_eq!(get(&v, 0, 0, 1, 3 + i % 4, 2 + i / 4), 10 + i);
    }
    // Neighbours untouched.
    assert_eq!(get(&v, 0, 0, 1, 2, 2), 0);
    assert_eq!(get(&v, 0, 0, 1, 7, 2), 0);
    assert_eq!(get(&v, 0, 0, 1, 3, 4), 0);
    // Raw layout of the first page: x 0..7 of row 0 are words 0,1,4,5,8,9,
    // 12,13; row 1 is +2; rows 2-3 are +16 (columns of 16 words).
    let mut v = vec![0u32; mem::VRAM_WORDS];
    let p0 = pos(0, 0, 0, 0, 0);
    let px: Vec<u32> = (0..4 * 4).map(|i| 0x100 + i).collect(); // 4×4
    xfer::image_pixels(&mut v, b, p0, trxreg(4, 4), 0, &px);
    assert_eq!(v[0], 0x100); // (0,0)
    assert_eq!(v[1], 0x101); // (1,0)
    assert_eq!(v[4], 0x102); // (2,0)
    assert_eq!(v[5], 0x103); // (3,0)
    assert_eq!(v[2], 0x104); // (0,1)
    assert_eq!(v[16], 0x108); // (0,2)
    assert_eq!(v[18], 0x10C); // (0,3)
                              // Continuing a transfer: first = 6 writes pixels 6, 7; the rest is past
                              // the 4×2 rectangle and dropped; the count stops at w × h.
    let mut v = vec![0u32; mem::VRAM_WORDS];
    let rr = trxreg(4, 2);
    assert_eq!(xfer::image_pixels(&mut v, b, p0, rr, 6, &[1, 2, 3, 4]), 8);
    assert_eq!(get(&v, 0, 0, 1, 2, 1), 1); // pixel 6 = (2, 1)
    assert_eq!(get(&v, 0, 0, 1, 3, 1), 2); // pixel 7 = (3, 1)
    assert_eq!(get(&v, 0, 0, 1, 0, 2), 0); // pixel 8 dropped
                                           // An unknown destination format writes nothing and the cursor stays.
    let b = blt(0, 0, 0, 0, 1, 0x3F);
    assert_eq!(xfer::image_pixels(&mut v, b, p0, rr, 0, &[9; 8]), 8);
    assert_eq!(get(&v, 0, 0, 1, 0, 0), 0);
}

fn copy_row(dir: u64) -> Vec<u32> {
    let mut v = vec![0u32; mem::VRAM_WORDS];
    for x in 0..8 {
        put(&mut v, 0, 0, 1, x, 0, x + 1); // row 0 = 1 2 3 4 5 6 7 8
    }
    let b = blt(0, 1, 0, 0, 1, 0);
    // Copy 4×1 from x 0 to x 2 (overlapping by two pixels).
    let r = xfer::local_copy(&mut v, b, pos(0, 0, 2, 0, dir), trxreg(4, 1));
    assert_eq!(r, xfer::CopyResult::Copied { mixed_size: false });
    (0..8).map(|x| get(&v, 0, 0, 1, x, 0)).collect()
}

#[test]
fn local_copy_direction_decides_overlapping_horizontal_copies() {
    // DIR 0: left to right, each pixel reads what earlier writes left:
    //   d2 = s0 = 1, d3 = s1 = 2, d4 = s2 (now 1) = 1, d5 = s3 (now 2) = 2
    assert_eq!(copy_row(0), [1, 2, 1, 2, 1, 2, 7, 8]);
    // DIR 1 (bottom-left first): still left to right in x for a single row.
    assert_eq!(copy_row(1), [1, 2, 1, 2, 1, 2, 7, 8]);
    // DIR 2 (top-right first): right to left: d5 = s3 = 4, d4 = s2 = 3,
    // d3 = s1 = 2, d2 = s0 = 1.
    assert_eq!(copy_row(2), [1, 2, 1, 2, 3, 4, 7, 8]);
    assert_eq!(copy_row(3), [1, 2, 1, 2, 3, 4, 7, 8]);
}

fn copy_col(dir: u64) -> Vec<u32> {
    let mut v = vec![0u32; mem::VRAM_WORDS];
    for y in 0..6 {
        put(&mut v, 0, 0, 1, 0, y, y + 1); // column 0 = 1..6
    }
    let b = blt(0, 1, 0, 0, 1, 0);
    // Copy 1×4 from y 0 to y 2.
    xfer::local_copy(&mut v, b, pos(0, 0, 0, 2, dir), trxreg(1, 4));
    (0..6).map(|y| get(&v, 0, 0, 1, 0, y)).collect()
}

#[test]
fn local_copy_direction_decides_overlapping_vertical_copies() {
    // DIR 0 / 2: top row first: d2 = 1, d3 = 2, d4 = (1), d5 = (2).
    assert_eq!(copy_col(0), [1, 2, 1, 2, 1, 2]);
    assert_eq!(copy_col(2), [1, 2, 1, 2, 1, 2]);
    // DIR 1 / 3: bottom row first: d5 = s3 = 4, d4 = s2 = 3, d3 = 2, d2 = 1.
    assert_eq!(copy_col(1), [1, 2, 1, 2, 3, 4]);
    assert_eq!(copy_col(3), [1, 2, 1, 2, 3, 4]);
}

#[test]
fn local_copy_reports_mixed_sizes_and_unknown_formats() {
    let mut v = vec![0u32; mem::VRAM_WORDS];
    let r = xfer::local_copy(
        &mut v,
        blt(0, 1, 0, 0, 1, 2),
        pos(0, 0, 0, 0, 0),
        trxreg(1, 1),
    );
    assert_eq!(r, xfer::CopyResult::Copied { mixed_size: true });
    let r = xfer::local_copy(
        &mut v,
        blt(0, 1, 0x3F, 0, 1, 0),
        pos(0, 0, 0, 0, 0),
        trxreg(1, 1),
    );
    assert_eq!(r, xfer::CopyResult::UnknownFormats([Some(0x3F), None]));
    // The destination keeps the bits outside its field: PSMCT24 keeps the
    // alpha byte.
    let mut v = vec![0u32; mem::VRAM_WORDS];
    put(&mut v, 0, 0, 1, 0, 0, 0xAABB_CCDD);
    v[mem::locate(1, 64, 1, 0, 0).unwrap().word] = 0x7700_0000;
    xfer::local_copy(
        &mut v,
        blt(0, 1, 0, 1, 1, 1),
        pos(0, 0, 0, 0, 0),
        trxreg(1, 1),
    );
    assert_eq!(v[mem::locate(1, 64, 1, 0, 0).unwrap().word], 0x77BB_CCDD);
}

#[test]
fn load_clut_t4_csa3_lands_at_entries_48_to_63() {
    let mut v = vec![0u32; mem::VRAM_WORDS];
    // CLUT at CBP 1 (word 64), PSMCT32, BW 1: CLUT pixel i at (i % 8, i / 8).
    for i in 0..16u32 {
        put(&mut v, 0, 64, 1, i % 8, i / 8, 0x100 + i);
    }
    let mut clut = vec![0xDEAD; 512];
    let t = tex0(mem::PSMT4 as u64, 1, 0, 0, 3, 1);
    assert_eq!(xfer::load_clut(&v, &mut clut, t), None);
    for i in 0..16usize {
        assert_eq!(clut[48 + i], 0x100 + i as u32, "entry {}", 48 + i);
    }
    assert_eq!(clut[47], 0xDEAD);
    assert_eq!(clut[64], 0xDEAD);
    assert_eq!(clut.iter().filter(|&&c| c != 0xDEAD).count(), 16);
}

#[test]
fn load_clut_t8_swaps_index_bits_3_and_4() {
    let mut v = vec![0u32; mem::VRAM_WORDS];
    // CLUT pixel p at (p % 16, p / 16) holds 0x1000 + p.
    for p in 0..256u32 {
        put(&mut v, 0, 0, 1, p % 16, p / 16, 0x1000 + p);
    }
    let mut clut = vec![0xDEAD; 512];
    let t = tex0(mem::PSMT8 as u64, 0, 0, 0, 0, 1);
    assert_eq!(xfer::load_clut(&v, &mut clut, t), None);
    // Entry i reads pixel (i & 0xE7) | (bit 3 → bit 4) | (bit 4 → bit 3).
    assert_eq!(clut[0], 0x1000);
    assert_eq!(clut[8], 0x1000 + 16); // 0b01000 → 0b10000
    assert_eq!(clut[16], 0x1000 + 8); // 0b10000 → 0b01000
    assert_eq!(clut[24], 0x1000 + 24); // both set: unchanged
    assert_eq!(clut[9], 0x1000 + 17);
    assert_eq!(clut[0x28], 0x1000 + 0x30); // 0b101000 → 0b110000
    assert_eq!(clut[255], 0x1000 + 255);
    assert_eq!(clut[256], 0xDEAD); // beyond the 256 entries
                                   // It is a permutation: every pixel value shows up once.
    let mut seen: Vec<u32> = clut[..256].to_vec();
    seen.sort_unstable();
    assert!(seen
        .iter()
        .enumerate()
        .all(|(i, &s)| s == 0x1000 + i as u32));
}

#[test]
fn load_clut_unknown_entry_format_loads_zero_and_reports_it() {
    let v = vec![0xFFFF_FFFFu32; mem::VRAM_WORDS];
    let mut clut = vec![0xDEAD; 512];
    // CPSM 1 (PSMCT24) is not a CLUT format.
    let t = tex0(mem::PSMT4 as u64, 0, 1, 0, 0, 1);
    assert_eq!(xfer::load_clut(&v, &mut clut, t), Some(1));
    assert!(clut[..16].iter().all(|&c| c == 0));
    assert_eq!(clut[16], 0xDEAD);
    // CT16 entries are the raw 16-bit values.
    let mut v = vec![0u32; mem::VRAM_WORDS];
    put(&mut v, mem::PSMCT16, 0, 1, 3, 0, 0xBEEF);
    let t = tex0(mem::PSMT4 as u64, 0, 2, 0, 0, 1);
    xfer::load_clut(&v, &mut clut, t);
    assert_eq!(clut[3], 0xBEEF);
}
