// SPDX-License-Identifier: GPL-3.0-or-later
//! Band-parallel drawing (D120): random GIF streams (every primitive type,
//! frame / Z / texture formats incl. CLUT, blending, alpha and depth tests,
//! scissors wider than the buffer, render-to-texture overlaps, CLUT loads,
//! image transfers and local copies between primitives) must leave exactly
//! the same `Gs` (VRAM, CLUT, counters, everything) with 2, 3, 4 or 7 band
//! workers as with the serial renderer, also at internal scale 2 and 4.

use pc_port_gpu_ps2::{reg, Gs};

/// xorshift64* — fixed seeds, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 11) % n.max(1)
    }
    fn chance(&mut self, one_in: u64) -> bool {
        self.below(one_in) == 0
    }
    fn pick<T: Copy>(&mut self, v: &[T]) -> T {
        v[self.below(v.len() as u64) as usize]
    }
}

fn q(lo: u64, hi: u64) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&lo.to_le_bytes());
    b[8..].copy_from_slice(&hi.to_le_bytes());
    b
}

/// Appends A+D writes as one PACKED packet.
fn ad(out: &mut Vec<[u8; 16]>, writes: &[(u8, u64)]) {
    out.push(q(writes.len() as u64 | 1 << 15 | 1 << 60, 0xE));
    out.extend(writes.iter().map(|&(r, d)| q(d, r as u64)));
}

const TEX1_2: u8 = 0x15;

/// Pages (2048 words) the buffers of a scene are placed on: few enough
/// that frames, Z buffers, textures and CLUTs overlap now and then.
fn page(r: &mut Rng) -> u64 {
    r.pick(&[0, 2, 4, 6, 8, 12, 16])
}

/// Register writes that change the drawing state of context `c`.
fn state(r: &mut Rng, c: u8, out: &mut Vec<(u8, u64)>) {
    let fpsm = r.pick(&[0u64, 0, 0, 1, 2, 0x0A, 0x30, 0x13, 0x14]);
    let fbw = r.pick(&[1u64, 2, 3, 4]);
    let fbmsk = match r.below(4) {
        0 => r.next() & 0xFFFF_FFFF,
        1 => 0xFF00_0000,
        _ => 0,
    };
    out.push((
        reg::FRAME_1 + c,
        page(r) | fbw << 16 | fpsm << 24 | fbmsk << 32,
    ));
    // Mostly inside the buffer; sometimes wider than it (pixels then alias
    // the next row of pages) or empty.
    let w = fbw * 64;
    let x0 = r.below(24);
    let (x1, tall) = match r.below(6) {
        0 => (w + r.below(200), true),
        1 => (r.below(x0 + 1), false),
        _ => ((x0 + 16 + r.below(w)).min(w - 1), false),
    };
    let y0 = r.below(24);
    let y1 = y0 + if tall { 70 + r.below(70) } else { r.below(140) };
    out.push((reg::SCISSOR_1 + c, x0 | x1 << 16 | y0 << 32 | y1 << 48));
    let zpsm = r.pick(&[0u64, 1, 2, 10]);
    out.push((
        reg::ZBUF_1 + c,
        page(r) | zpsm << 24 | r.below(3).min(1) << 32,
    ));
    let test = r.below(3).min(1)
        | r.below(8) << 1
        | r.below(256) << 4
        | r.below(4) << 12
        | r.below(3).min(1) << 16
        | r.below(4) << 17;
    out.push((reg::TEST_1 + c, test));
    out.push((reg::ALPHA_1 + c, r.next() & 0xFF_0000_00FF));
    texture(r, c, out);
}

/// TEX0 (often with a CLUT load), TEX1 and CLAMP of context `c`.
fn texture(r: &mut Rng, c: u8, out: &mut Vec<(u8, u64)>) {
    let tpsm = r.pick(&[
        0u64, 0, 1, 2, 0x0A, 0x13, 0x13, 0x14, 0x14, 0x1B, 0x24, 0x2C, 0x30,
    ]);
    let off = r.below(32);
    // Textures and CLUTs mostly away from the frame and Z pages.
    let tp = if r.chance(3) {
        page(r)
    } else {
        r.pick(&[20, 24, 28])
    };
    let tbp = tp * 32 + r.pick(&[0, 0, off]);
    let cp = if r.chance(2) {
        page(r)
    } else {
        r.pick(&[21, 25])
    };
    let tex0 = tbp
        | r.pick(&[1u64, 2, 4]) << 14
        | tpsm << 20
        | r.range_tw() << 26
        | r.range_tw() << 30
        | r.below(2) << 34
        | r.below(4) << 35
        | (cp * 32 + r.below(4) * 4) << 37
        | r.pick(&[0u64, 2, 0x0A]) << 51
        | r.below(32) << 56
        | r.below(6) << 61;
    out.push((reg::TEX0_1 + c, tex0));
    let tex1 =
        r.below(2) | r.below(2) << 5 | r.below(6) << 6 | r.below(4) << 19 | r.below(4096) << 32;
    out.push((if c == 0 { reg::TEX1_1 } else { TEX1_2 }, tex1));
    let clamp = match r.below(3) {
        0 => r.below(4) | r.below(4) << 2,
        1 => r.next() & ((1 << 44) - 1),
        _ => {
            2 | 2 << 2
                | r.below(64) << 4
                | r.below(64) << 14
                | r.below(64) << 24
                | r.below(64) << 34
        }
    };
    out.push((reg::CLAMP_1 + c, clamp));
}

trait Tw {
    fn range_tw(&mut self) -> u64;
}
impl Tw for Rng {
    /// TW/TH: 4..128 texels.
    fn range_tw(&mut self) -> u64 {
        2 + self.below(6)
    }
}

/// Vertex registers and the kicking XYZ write.
fn vertex(r: &mut Rng, out: &mut Vec<(u8, u64)>, span: (u64, u64)) {
    let f = |r: &mut Rng, lo: f32, hi: f32| {
        (lo + (hi - lo) * (r.below(1 << 20) as f32 / (1u32 << 20) as f32)).to_bits() as u64
    };
    let qv = if r.chance(3) {
        f(r, 0.25, 3.0)
    } else {
        1.0f32.to_bits() as u64
    };
    out.push((reg::RGBAQ, (r.next() & 0xFFFF_FFFF) | qv << 32));
    out.push((reg::ST, f(r, -0.2, 1.5) | f(r, -0.2, 1.5) << 32));
    out.push((reg::UV, r.below(16 * 140) | r.below(16 * 140) << 16));
    // 12.4 coordinates around the buffers (XYOFFSET is 0 or 32 px).
    let x = r.below(span.0 * 16);
    let y = r.below(span.1 * 16);
    let z = match r.below(3) {
        0 => r.next() & 0xFFFF_FFFF,
        1 => r.below(1 << 16),
        _ => 0x8000,
    };
    let fog = r.chance(4);
    let a = if fog { reg::XYZF2 } else { reg::XYZ2 };
    let zf = if fog { z & 0xFF_FFFF } else { z };
    out.push((a, x | y << 16 | zf << 32));
}

/// A random scene as GIF qwords.
fn stream(r: &mut Rng) -> Vec<[u8; 16]> {
    let mut out = Vec::new();
    let mut w = Vec::new();
    for c in 0..2 {
        state(r, c, &mut w);
        w.push((
            reg::XYOFFSET_1 + c,
            if r.chance(3) {
                (32 * 16) | ((32 * 16) << 32)
            } else {
                0
            },
        ));
    }
    w.push((reg::TEXA, r.next() & 0x80FF_FF80_00FF));
    ad(&mut out, &w);
    let span = (r.pick(&[140u64, 300]), r.pick(&[100u64, 170]));
    for _ in 0..16 + r.below(24) {
        let mut w = Vec::new();
        match r.below(12) {
            0 => {
                let c = r.below(2) as u8;
                state(r, c, &mut w)
            }
            1..=2 => {
                // Texture only: primitives before and after can share a
                // segment, with a CLUT load in between.
                let c = r.below(2) as u8;
                texture(r, c, &mut w)
            }
            3 => {
                // Host→local image (then the IMAGE data packet below).
                let dpsm = r.pick(&[0u64, 2, 0x13, 0x14]);
                let dbp = page(r) * 32 + r.below(32);
                w.push((
                    reg::BITBLTBUF,
                    (dbp | r.pick(&[1u64, 2]) << 16 | dpsm << 24) << 32,
                ));
                w.push((reg::TRXPOS, (r.below(64) | r.below(64) << 16) << 32));
                w.push((reg::TRXREG, 16 | 8 << 32));
                w.push((reg::TRXDIR, 0));
                ad(&mut out, &w);
                let qwords = 16
                    * 8
                    * [32, 16, 8, 4][[0u64, 2, 0x13, 0x14]
                        .iter()
                        .position(|&p| p == dpsm)
                        .unwrap()]
                    / 128;
                out.push(q(qwords | 1 << 15 | 2 << 58, 0));
                for _ in 0..qwords {
                    out.push(q(r.next(), r.next()));
                }
                continue;
            }
            4 if r.chance(2) => {
                // Local→local copy.
                let (sbp, dbp) = (page(r) * 32, page(r) * 32 + r.below(32));
                let psm = r.pick(&[0u64, 2, 0x13]);
                w.push((
                    reg::BITBLTBUF,
                    sbp | 2 << 16 | psm << 24 | (dbp | 2 << 16 | psm << 24) << 32,
                ));
                w.push((
                    reg::TRXPOS,
                    r.below(32) | r.below(32) << 16 | (r.below(32) | r.below(32) << 16) << 32,
                ));
                w.push((reg::TRXREG, 24 | 16 << 32));
                w.push((reg::TRXDIR, 2));
            }
            _ => {
                let prim = r.pick(&[0u64, 1, 2, 3, 3, 4, 4, 5, 6, 6]);
                let attrs = r.below(2) << 3
                    | r.below(2) << 4
                    | r.below(2) << 6
                    | r.below(2) << 8
                    | r.below(2) << 9;
                w.push((reg::PRIM, prim | attrs));
                for _ in 0..r.pick(&[1u64, 2, 3, 4, 6, 9]) {
                    vertex(r, &mut w, span);
                }
            }
        }
        ad(&mut out, &w);
    }
    out
}

/// A `Gs` with random VRAM and CLUT.
fn base(r: &mut Rng) -> Gs {
    let mut gs = Gs::default();
    for v in gs.vram.iter_mut().take(32 * 2048) {
        *v = r.next() as u32;
    }
    for c in gs.clut.iter_mut() {
        *c = r.next() as u32;
    }
    gs
}

/// Feeds `s` in the chunks `cuts` gives (the same for every run).
fn feed(gs: &mut Gs, s: &[[u8; 16]], cuts: &[usize]) {
    let mut i = 0;
    for &n in cuts.iter().cycle() {
        if i >= s.len() {
            break;
        }
        let n = n.min(s.len() - i);
        gs.gif_qwords(&s[i..i + n]);
        i += n;
    }
}

fn check(scenes: u64, scale: u32, seed: u64) {
    let mut r = Rng(seed);
    let mut total = pc_port_gpu_ps2::BandStats::default();
    let mut changed = 0;
    for n in 0..scenes {
        let start = base(&mut r);
        let s = stream(&mut r);
        let cuts: Vec<usize> = (0..8).map(|_| 40 + r.below(600) as usize).collect();
        let mut serial = start.clone();
        serial.set_scale(scale).unwrap();
        serial.set_draw_threads(1);
        feed(&mut serial, &s, &cuts);
        changed += (serial.vram != start.vram) as u32;
        let runs = [
            (2, 0, false),
            (3, 0, false),
            (4, 0, false),
            (7, 0, false),
            (4, u64::MAX, false),
            (3, 4096, false),
            (2, 0, true),
            (3, 0, true),
            (5, 0, true),
        ];
        for (threads, min_work, reversed) in runs {
            let mut par = start.clone();
            par.set_scale(scale).unwrap();
            par.set_draw_threads(threads);
            par.set_draw_min_work(min_work);
            par.set_draw_reversed(reversed);
            feed(&mut par, &s, &cuts);
            let st = par.band_stats();
            total.parallel += st.parallel;
            total.serial += st.serial;
            total.conflicts += st.conflicts;
            total.alone += st.alone;
            assert!(
                par.vram == serial.vram,
                "scene {n} threads {threads} scale {scale}: VRAM differs"
            );
            assert!(
                par == serial,
                "scene {n} threads {threads} scale {scale}: state differs"
            );
        }
    }
    // The generator must reach every path of the band renderer.
    assert!(
        changed as u64 > scenes * 3 / 4,
        "only {changed} scenes drew"
    );
    assert!(total.parallel > scenes * 8, "{total:?}");
    assert!(total.serial > scenes, "{total:?}");
    assert!(total.conflicts > scenes, "{total:?}");
    assert!(total.alone > scenes, "{total:?}");
}

#[test]
fn band_workers_match_the_serial_renderer() {
    check(60, 1, 0x5EED_0001);
}

#[test]
fn band_workers_match_the_serial_renderer_upscaled() {
    check(6, 2, 0x5EED_0002);
    check(2, 4, 0x5EED_0004);
}

/// Feeds one batch with several band workers (every segment parallel) and
/// returns the GS; the serial renderer must give the same state.
fn batch(writes: &[(u8, u64)]) -> Gs {
    let mut s = Vec::new();
    ad(&mut s, writes);
    let mut serial = Gs::default();
    serial.set_draw_threads(1);
    serial.gif_qwords(&s);
    let mut par = Gs::default();
    par.set_draw_threads(4);
    par.set_draw_min_work(0);
    par.gif_qwords(&s);
    assert!(
        par == serial,
        "band workers differ from the serial renderer"
    );
    let mut rev = Gs::default();
    rev.set_draw_threads(4);
    rev.set_draw_min_work(0);
    rev.set_draw_reversed(true);
    rev.gif_qwords(&s);
    assert!(
        rev == serial,
        "reversed stripes differ from the serial renderer"
    );
    par
}

/// 64×64 CT32 frame at page 0, no Z, full scissor.
fn frame_at_page_0() -> Vec<(u8, u64)> {
    vec![
        (reg::FRAME_1, 1 << 16),
        (reg::SCISSOR_1, 63 << 16 | 63 << 48),
        (reg::XYOFFSET_1, 0),
        (reg::TEST_1, 0),
    ]
}

/// A sprite over the whole 64×64 frame, UV from `uv0` to `uv1`.
fn sprite(prim_attrs: u64, rgba: u64, uv0: u64, uv1: u64) -> Vec<(u8, u64)> {
    vec![
        (reg::PRIM, 6 | prim_attrs),
        (reg::RGBAQ, rgba),
        (reg::UV, uv0),
        (reg::XYZ2, 0),
        (reg::UV, uv1),
        (reg::XYZ2, (64 * 16) | ((64 * 16) << 16)),
    ]
}

#[test]
fn clut_load_waits_for_pending_draws_into_its_page() {
    let mut w = frame_at_page_0();
    w.extend(sprite(0, 0x8012_3456, 0, 0));
    // PSMT8 texture, CLUT from block 0 (the frame just drawn), CLD = 1.
    w.push((reg::TEX0_1, 0x13 << 20 | 1 << 61));
    let gs = batch(&w);
    assert!(
        gs.clut[..256].iter().all(|&c| c == 0x8012_3456),
        "{:x?}",
        &gs.clut[..4]
    );
}

#[test]
fn render_to_texture_in_one_batch_samples_the_new_pixels() {
    let mut w = frame_at_page_0();
    // Rows 0..31 red, 32..63 green.
    w.extend(sprite(0, 0x8000_00FF, 0, 0));
    w.push((reg::SCISSOR_1, 63 << 16 | 32 << 32 | 63 << 48));
    w.extend(sprite(0, 0x8000_FF00, 0, 0));
    // Second pass: frame at page 8, textured (DECAL, UV) from page 0,
    // upside down: row y samples texel row 63 - y (another stripe).
    w.push((reg::SCISSOR_1, 63 << 16 | 63 << 48));
    w.push((reg::FRAME_1, 8 | 1 << 16));
    w.push((reg::TEX0_1, 1 << 14 | 6 << 26 | 6 << 30 | 1 << 34 | 1 << 35));
    w.extend(sprite(
        1 << 4 | 1 << 8,
        0x8080_8080,
        (64 * 16) << 16,
        64 * 16,
    ));
    let gs = batch(&w);
    let at = |x, y| {
        gs.vram[pc_port_gpu_ps2::mem::locate(0, 8 * 2048, 1, x, y)
            .unwrap()
            .word]
    };
    assert_eq!((at(10, 5), at(10, 50)), (0x8000_FF00, 0x8000_00FF));
}
