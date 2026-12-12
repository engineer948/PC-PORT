//! Lines on the compute rasterizer (D72) vs the GS software renderer: random
//! line lists/strips (flat and Gouraud, Z test, blending, long and
//! degenerate lines, endpoints off screen) must match word for word, and a
//! known-value check that the last pixel is not drawn.
//! Skipped without Vulkan unless `PCPORT_REQUIRE_VULKAN=1`.

use pc_port_gpu_ps2::{mem, reg, Gs, GsOp, VRAM_WORDS};
use pc_port_gpu_vk::hwraster::HwRaster;
use pc_port_gpu_vk::{Gpu, VkError};

fn gpu() -> Option<Gpu> {
    match Gpu::headless() {
        Ok(g) => Some(g),
        Err(e @ (VkError::NoLoader(_) | VkError::NoDevice(_))) => {
            if std::env::var("PCPORT_REQUIRE_VULKAN").as_deref() == Ok("1") {
                panic!("Vulkan required but unavailable: {e}");
            }
            eprintln!("skipped: {e}");
            None
        }
        Err(e) => panic!("{e}"),
    }
}

/// xorshift64*: deterministic across platforms.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// XYOFFSET so that window coordinates can be negative.
const OFF: u64 = 2048 * 16;

/// Replays `gs`'s recording on the GPU from `before` and compares.
fn check(g: &Gpu, before: &[u32], clut: &[u32], gs: &mut Gs) -> usize {
    let ops = gs.record.take().unwrap();
    assert!(ops.iter().all(|o| matches!(o, GsOp::Draw(_))));
    let (mut vram, mut clut) = (before.to_vec(), clut.to_vec());
    let mut hw = HwRaster::new(g).unwrap();
    let rep = hw.draw(&mut vram, &mut clut, &ops).unwrap();
    assert_eq!(rep.skipped, vec![], "lines must not be skipped");
    if let Some(w) = (0..VRAM_WORDS).find(|&w| vram[w] != gs.vram[w]) {
        panic!(
            "word {w:#x}: gpu {:#010x} ref {:#010x} (before {:#010x})",
            vram[w], gs.vram[w], before[w]
        );
    }
    (0..VRAM_WORDS).filter(|&w| before[w] != gs.vram[w]).count()
}

#[test]
fn random_lines_match_bit_for_bit() {
    let Some(g) = gpu() else { return };
    let mut r = Rng(0x11AE_5EED_0000_0001);
    let mut changed = 0;
    for _ in 0..6 {
        let mut gs = Gs::default();
        for w in gs.vram.iter_mut() {
            *w = r.next() as u32;
        }
        let fpsm = [0x00u64, 0x01, 0x02, 0x0A][r.below(4) as usize];
        gs.write_reg(reg::FRAME_1, 10 << 16 | fpsm << 24);
        gs.write_reg(reg::SCISSOR_1, 20 | 600 << 16 | 10 << 32 | 430 << 48);
        gs.write_reg(reg::XYOFFSET_1, OFF | OFF << 32);
        // Z buffer at page 0x90 (word 0x48000), clear of the frame.
        gs.write_reg(reg::ZBUF_1, 0x90 | r.below(2) << 24 | r.below(2) << 32);
        let before = gs.vram.clone();
        let clut = gs.clut.clone();
        gs.record = Some(Vec::new());
        for _ in 0..60 {
            let test = if r.below(2) == 0 {
                0
            } else {
                1 << 16 | (1 + r.below(3)) << 17
            };
            gs.write_reg(reg::TEST_1, test);
            gs.write_reg(reg::ALPHA_1, r.next() & 0xFF | r.below(256) << 32);
            let prim = 1 + r.below(2); // line list / strip
            let attrs = prim | r.below(2) << 3 | r.below(2) << 6;
            gs.write_reg(reg::PRIM, attrs);
            for _ in 0..2 + r.below(4) {
                // Mostly on screen, sometimes far off, sometimes degenerate.
                let span = if r.below(8) == 0 { 6000 } else { 700 };
                let (x, y) = (r.below(span) as i64 - 40, r.below(span) as i64 - 40);
                let x = (OFF as i64 + x * 16 + r.below(16) as i64) as u64;
                let y = (OFF as i64 + y * 16 + r.below(16) as i64) as u64;
                gs.write_reg(reg::RGBAQ, r.next() & 0xFFFF_FFFF);
                let z = [0u64, 100, 101, 0xFFFF_FFFF][r.below(4) as usize];
                let z = if r.below(2) == 0 { r.next() >> 32 } else { z };
                gs.write_reg(reg::XYZ2, x | y << 16 | z << 32);
            }
        }
        changed += check(&g, &before, &clut, &mut gs);
    }
    assert!(changed > 5_000, "lines drew too little: {changed}");
}

#[test]
fn horizontal_line_skips_its_last_pixel() {
    let Some(g) = gpu() else { return };
    let mut gs = Gs::default();
    gs.write_reg(reg::FRAME_1, 10 << 16);
    gs.write_reg(reg::SCISSOR_1, 639 << 16 | 447 << 48);
    let before = gs.vram.clone();
    let clut = gs.clut.clone();
    gs.record = Some(Vec::new());
    gs.write_reg(reg::PRIM, 1);
    gs.write_reg(reg::RGBAQ, 0x8011_2233);
    gs.write_reg(reg::XYZ2, (10 << 4) | (5 << 4) << 16);
    gs.write_reg(reg::XYZ2, (20 << 4) | (5 << 4) << 16);
    let ops = gs.record.take().unwrap();
    let (mut vram, mut clut) = (before, clut);
    HwRaster::new(&g)
        .unwrap()
        .draw(&mut vram, &mut clut, &ops)
        .unwrap();
    let px = |x| mem::read(&vram, mem::locate(mem::PSMCT32, 0, 10, x, 5).unwrap());
    // Pixels 10..=19 drawn, 9 and 20 (the end point) not.
    assert_eq!(px(9), 0);
    for x in 10..20 {
        assert_eq!(px(x), 0x8011_2233, "x = {x}");
    }
    assert_eq!(px(20), 0);
}
