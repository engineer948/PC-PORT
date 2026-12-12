//! Random differential tests: compute rasterizer vs the GS software renderer
//! (D70). Random scenes (frame formats, FBMSK, scissor, points, sprites,
//! triangle lists/strips/fans, flat/Gouraud, FST textures in every supported
//! format with all TFX/TCC/wrap modes, nearest + bilinear) are drawn by
//! `gpu-ps2` with recording on; the recorded calls are replayed on the GPU
//! over the VRAM snapshot taken before the first draw and the whole 4 MiB
//! must match word for word. STQ textures (f32 on the GPU) match up to a
//! small tolerance. Skipped without Vulkan unless `PCPORT_REQUIRE_VULKAN=1`.

use pc_port_gpu_ps2::{reg, Gs, VRAM_WORDS};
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
    fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + self.below((hi - lo + 1) as u64) as i32
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
}

/// XYOFFSET so that window coordinates can be negative.
const OFF: i32 = 2048 * 16;
/// Texture area (words) far away from every frame buffer.
const TBP: u64 = 0x2000; // × 64 words = word 0x80000

#[derive(Clone, Copy)]
struct Opts {
    textured: bool,
    stq: bool,
}

/// Sets up one random scene's state and returns the GS ready to draw.
fn setup(r: &mut Rng, gs: &mut Gs) {
    // Random VRAM: textures and the frame's old contents.
    for w in gs.vram.iter_mut() {
        *w = r.next() as u32;
    }
    let fpsm = [0x00u64, 0x01, 0x02, 0x0A][r.below(4) as usize];
    let fbmsk = if r.chance(30) {
        r.next() & 0xFFFF_FFFF
    } else {
        0
    };
    gs.write_reg(reg::FRAME_1, 10 << 16 | fpsm << 24 | fbmsk << 32);
    let (x0, y0) = (r.range(0, 100) as u64, r.range(0, 100) as u64);
    let (x1, y1) = (x0 + r.range(50, 539) as u64, y0 + r.range(50, 347) as u64);
    gs.write_reg(reg::SCISSOR_1, x0 | x1 << 16 | y0 << 32 | y1 << 48);
    gs.write_reg(reg::XYOFFSET_1, (OFF as u64) | (OFF as u64) << 32);
    gs.write_reg(reg::TEST_1, 0);
}

fn texture(r: &mut Rng, gs: &mut Gs) {
    let tpsm = [0x00u64, 0x01, 0x02, 0x0A][r.below(4) as usize];
    let (tw, th) = (r.range(2, 8) as u64, r.range(2, 8) as u64);
    let tcc = r.below(2);
    let tfx = r.below(4);
    gs.write_reg(
        reg::TEX0_1,
        TBP | 4 << 14 | tpsm << 20 | tw << 26 | th << 30 | tcc << 34 | tfx << 35,
    );
    let (wms, wmt) = (r.below(4), r.below(4));
    let lo = |r: &mut Rng| r.below(1 << 8);
    gs.write_reg(
        reg::CLAMP_1,
        wms | wmt << 2 | lo(r) << 4 | lo(r) << 14 | lo(r) << 24 | lo(r) << 34,
    );
    // TEX1: LCM, MMAG, MMIN, L, K (signed 1/16).
    let k = (r.range(-40, 40) as u64) & 0xFFF;
    gs.write_reg(
        reg::TEX1_1,
        r.below(2) | r.below(2) << 5 | r.below(6) << 6 | r.below(4) << 19 | k << 32,
    );
    gs.write_reg(
        reg::TEXA,
        r.below(256) | r.below(2) << 15 | r.below(256) << 32,
    );
}

fn vertex(r: &mut Rng, gs: &mut Gs, c: (i32, i32), o: Opts) {
    let x = (OFF + c.0 * 16 + r.range(0, 15)) as u64;
    let y = (OFF + c.1 * 16 + r.range(0, 15)) as u64;
    let q = if o.stq {
        f32::from_bits(0x3F80_0000) * (0.25 + r.below(400) as f32 / 100.0)
    } else {
        1.0
    };
    gs.write_reg(
        reg::RGBAQ,
        (r.next() as u32) as u64 | (q.to_bits() as u64) << 32,
    );
    if o.stq {
        let s = (r.below(3000) as f32 / 1000.0 - 1.0) * q;
        let t = (r.below(3000) as f32 / 1000.0 - 1.0) * q;
        gs.write_reg(reg::ST, s.to_bits() as u64 | (t.to_bits() as u64) << 32);
    } else {
        gs.write_reg(reg::UV, r.below(1 << 13) | r.below(1 << 13) << 16);
    }
    gs.write_reg(reg::XYZ2, x | y << 16);
}

/// Draws `n` random primitives; returns how many vertices were kicked.
fn scene(r: &mut Rng, gs: &mut Gs, n: usize, o: Opts) {
    for _ in 0..n {
        let prim = [0u64, 3, 4, 5, 6, 6][r.below(6) as usize];
        let tex = o.textured && prim != 0;
        if tex {
            texture(r, gs);
        }
        let attrs = prim | r.below(2) << 3 | (tex as u64) << 4 | (!o.stq as u64) << 8;
        gs.write_reg(reg::PRIM, attrs);
        let centre = (r.range(-40, 680), r.range(-40, 480));
        let verts = match prim {
            0 => 1,
            6 => 2,
            3 => 3,
            _ => r.range(3, 6) as usize,
        };
        for _ in 0..verts {
            let c = (centre.0 + r.range(-120, 120), centre.1 + r.range(-120, 120));
            vertex(r, gs, c, o);
        }
    }
}

/// Runs `scenes` random scenes and returns (differing words, words drawn
/// by the reference) summed over all scenes.
fn run(seed: u64, scenes: usize, o: Opts) -> Option<(usize, usize)> {
    let g = gpu()?;
    let mut hw = HwRaster::new(&g).expect("compute rasterizer");
    let mut r = Rng(seed);
    let (mut diff, mut changed) = (0, 0);
    for i in 0..scenes {
        let mut gs = Gs::default();
        setup(&mut r, &mut gs);
        let before = gs.vram.clone();
        let mut clut = gs.clut.clone();
        gs.record = Some(Vec::new());
        scene(&mut r, &mut gs, 24, o);
        let calls = gs.record.take().unwrap();
        let mut vram = before.clone();
        let rep = hw.draw(&mut vram, &mut clut, &calls).unwrap();
        let draws = calls
            .iter()
            .filter(|c| matches!(c, pc_port_gpu_ps2::GsOp::Draw(_)))
            .count();
        assert_eq!(rep.drawn + rep.skipped.len(), draws);
        for (_, why) in &rep.skipped {
            assert_eq!(
                *why,
                pc_port_gpu_vk::hwpack::Skip::Empty,
                "scene {i}: only empty prims may be skipped"
            );
        }
        assert_eq!(vram.len(), VRAM_WORDS);
        let d: Vec<usize> = (0..VRAM_WORDS).filter(|&w| vram[w] != gs.vram[w]).collect();
        if !o.stq {
            if let Some(&w) = d.first() {
                panic!(
                    "scene {i} (seed {seed}): {} words differ, first at {w:#x}: gpu {:#010x} ref {:#010x} (before {:#010x})",
                    d.len(),
                    vram[w],
                    gs.vram[w],
                    before[w]
                );
            }
        }
        diff += d.len();
        changed += (0..VRAM_WORDS).filter(|&w| before[w] != gs.vram[w]).count();
    }
    Some((diff, changed))
}

#[test]
fn untextured_scenes_match_bit_for_bit() {
    let o = Opts {
        textured: false,
        stq: false,
    };
    if let Some((_, changed)) = run(0x1234_5678_9ABC_DEF1, 12, o) {
        assert!(changed > 10_000, "scenes drew too little: {changed}");
    }
}

#[test]
fn fst_textured_scenes_match_bit_for_bit() {
    let o = Opts {
        textured: true,
        stq: false,
    };
    if let Some((_, changed)) = run(0x0BAD_F00D_DEAD_BEEF, 12, o) {
        assert!(changed > 10_000, "scenes drew too little: {changed}");
    }
}

#[test]
fn stq_textured_scenes_match_within_tolerance() {
    let o = Opts {
        textured: true,
        stq: true,
    };
    if let Some((diff, changed)) = run(0x5EED_5EED_5EED_5EED, 8, o) {
        assert!(changed > 10_000, "scenes drew too little: {changed}");
        eprintln!("STQ: {diff} of {changed} drawn words differ");
        // f32 vs f64 texture coordinates: only texel-boundary pixels differ.
        assert!(
            diff * 100 <= changed,
            "{diff} of {changed} drawn words differ (> 1 %)"
        );
    }
}
