//! Random differential tests: compute rasterizer vs the GS software renderer
//! (D70). Random scenes (frame formats, FBMSK, scissor, points, sprites,
//! triangle lists/strips/fans, flat/Gouraud, FST textures in every supported
//! format with all TFX/TCC/wrap modes, nearest + bilinear) are drawn by
//! `gpu-ps2` with recording on; the recorded calls are replayed on the GPU
//! over the VRAM snapshot taken before the first draw and the whole 4 MiB
//! must match word for word. STQ textures (f32 on the GPU) match up to a
//! small tolerance. Skipped without Vulkan unless `PCPORT_REQUIRE_VULKAN=1`.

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

fn vertex(r: &mut Rng, gs: &mut Gs, c: (i32, i32), o: Opts, z: u64, col: Option<u32>) {
    let x = (OFF + c.0 * 16 + r.range(0, 15)) as u64;
    let y = (OFF + c.1 * 16 + r.range(0, 15)) as u64;
    let q = if o.stq {
        f32::from_bits(0x3F80_0000) * (0.25 + r.below(400) as f32 / 100.0)
    } else {
        1.0
    };
    let rgba = col.unwrap_or_else(|| r.next() as u32);
    gs.write_reg(reg::RGBAQ, rgba as u64 | (q.to_bits() as u64) << 32);
    if o.stq {
        let s = (r.below(3000) as f32 / 1000.0 - 1.0) * q;
        let t = (r.below(3000) as f32 / 1000.0 - 1.0) * q;
        gs.write_reg(reg::ST, s.to_bits() as u64 | (t.to_bits() as u64) << 32);
    } else {
        gs.write_reg(reg::UV, r.below(1 << 13) | r.below(1 << 13) << 16);
    }
    gs.write_reg(reg::XYZ2, x | y << 16 | z << 32);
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
            vertex(r, gs, c, o, 0, None);
        }
    }
}

/// What a run replayed and compared.
#[derive(Default)]
struct Stats {
    diff: usize,
    changed: usize,
    draws: usize,
    images: usize,
    copies: usize,
    cluts: usize,
}

/// Runs `scenes` random scenes: `prep` sets up the GS state (before the
/// VRAM snapshot), `body` issues the recorded commands. With `exact` any
/// differing word fails the test.
fn harness<S>(
    seed: u64,
    scenes: usize,
    exact: bool,
    prep: impl Fn(&mut Rng, &mut Gs) -> S,
    body: impl Fn(&mut Rng, &mut Gs, &S),
) -> Option<Stats> {
    let g = gpu()?;
    let mut hw = HwRaster::new(&g).expect("compute rasterizer");
    let mut r = Rng(seed);
    let mut st = Stats::default();
    for i in 0..scenes {
        let mut gs = Gs::default();
        let s = prep(&mut r, &mut gs);
        let before = gs.vram.clone();
        let mut clut = gs.clut.clone();
        gs.record = Some(Vec::new());
        body(&mut r, &mut gs, &s);
        let calls = gs.record.take().unwrap();
        let mut vram = before.clone();
        let rep = hw.draw(&mut vram, &mut clut, &calls).unwrap();
        let draws = calls.iter().filter(|c| matches!(c, GsOp::Draw(_))).count();
        st.draws += draws;
        st.images += calls
            .iter()
            .filter(|c| matches!(c, GsOp::Image { .. }))
            .count();
        st.copies += calls
            .iter()
            .filter(|c| matches!(c, GsOp::Copy { .. }))
            .count();
        st.cluts += calls
            .iter()
            .filter(|c| matches!(c, GsOp::Clut { .. }))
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
        if exact {
            if let Some(&w) = d.first() {
                panic!(
                    "scene {i} (seed {seed:#x}): {} words differ, first at {w:#x}: gpu {:#010x} ref {:#010x} (before {:#010x})",
                    d.len(),
                    vram[w],
                    gs.vram[w],
                    before[w]
                );
            }
        }
        st.diff += d.len();
        st.changed += (0..VRAM_WORDS).filter(|&w| before[w] != gs.vram[w]).count();
    }
    Some(st)
}

/// Runs `scenes` random scenes and returns (differing words, words drawn
/// by the reference) summed over all scenes.
fn run(seed: u64, scenes: usize, o: Opts) -> Option<(usize, usize)> {
    let st = harness(seed, scenes, !o.stq, setup, |r, gs, _| scene(r, gs, 24, o))?;
    Some((st.diff, st.changed))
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

// ---------------------------------------------------------------------------
// D72 scenes: blending, alpha/depth test, every layout, CLUT, transfers.
//
// VRAM map (words) keeping frame, Z, texture and CLUT ranges disjoint within
// one draw: frame at 0 (FBW 10, <= 448 lines: < 0x46000), Z at 0x80000
// (ZBP 0x100, < 0xC6000), textures at 0xD0000 (< 0xE0000), CLUT pages from
// 0xE8000 (< 0xF0000). Render-to-texture draws use the texture area as the
// frame (FBW 4, 256 x 256) and are never textured themselves.
// ---------------------------------------------------------------------------

/// Texture base in 64-word units (word 0xD0000).
const TBP2: u64 = 0x3400;
/// First CLUT page in 64-word units (word 0xE8000); pages are 32 units apart.
const CBP2: u64 = 0x3A00;
/// Z buffer base in 2048-word pages (word 0x80000).
const ZBP2: u64 = 0x100;
/// Texture area base in 2048-word pages (render-to-texture frame).
const TEX_FBP: u64 = 0x1A0;

/// Every format with a memory layout.
const ALL_PSM: [u64; 13] = [
    0x00, 0x01, 0x02, 0x0A, 0x13, 0x14, 0x1B, 0x24, 0x2C, 0x30, 0x31, 0x32, 0x3A,
];
const COLOUR_PSM: [u64; 4] = [0x00, 0x01, 0x02, 0x0A];

#[derive(Clone, Copy)]
struct Cfg {
    /// Random ABE/ALPHA/TEST/ZBUF per primitive.
    blend: bool,
    /// Frame formats: every layout instead of the four colour ones.
    any_frame: bool,
    /// Texture formats: every layout (indexed + Z) with CLUT loads.
    indexed: bool,
    /// Primitives textured (percent).
    tex_pct: u64,
}

/// Per-scene random state.
struct Sc {
    /// Values vertex Z and the initial Z buffer are drawn from (ties).
    pool: [u32; 4],
}

fn setup2(r: &mut Rng, gs: &mut Gs, cfg: Cfg) -> Sc {
    for w in gs.vram.iter_mut() {
        *w = r.next() as u32;
    }
    let pool = [
        0x100,
        0x2000,
        0x2000_2000,
        [0xFFFF, 0xFF_FFFF, r.next() as u32, 0x8000_0000][r.below(4) as usize],
    ];
    // Z buffer contents that tie with the pool values about half the time.
    if r.chance(60) {
        for w in &mut gs.vram[0x80000..0xC6000] {
            if r.chance(70) {
                *w = pool[r.below(4) as usize];
            }
        }
    }
    set_frame(r, gs, cfg, 10, 0);
    gs.write_reg(reg::XYOFFSET_1, (OFF as u64) | (OFF as u64) << 32);
    gs.write_reg(reg::TEST_1, 0);
    // Scissor of the whole scene.
    let (x0, y0) = (r.range(0, 100) as u64, r.range(0, 100) as u64);
    let (x1, y1) = (x0 + r.range(50, 539) as u64, y0 + r.range(50, 347) as u64);
    gs.write_reg(reg::SCISSOR_1, x0 | x1 << 16 | y0 << 32 | y1 << 48);
    Sc { pool }
}

fn set_frame(r: &mut Rng, gs: &mut Gs, cfg: Cfg, fbw: u64, fbp: u64) {
    let fpsm = if cfg.any_frame {
        ALL_PSM[r.below(13) as usize]
    } else {
        COLOUR_PSM[r.below(4) as usize]
    };
    let fbmsk = if r.chance(30) {
        r.next() & 0xFFFF_FFFF
    } else {
        0
    };
    gs.write_reg(reg::FRAME_1, fbp | fbw << 16 | fpsm << 24 | fbmsk << 32);
}

/// Random blend/test/Z state of one primitive; returns (ABE, aref, ztest).
fn prim_state(r: &mut Rng, gs: &mut Gs, ztest_ok: bool) -> (u64, u64) {
    let abe = r.chance(60) as u64;
    let fix = if r.chance(30) { 0x80 } else { r.below(256) };
    gs.write_reg(
        reg::ALPHA_1,
        r.below(4) | r.below(4) << 2 | r.below(3) << 4 | r.below(4) << 6 | fix << 32,
    );
    let aref = r.below(256);
    let ate = r.chance(50) as u64;
    let zte = (ztest_ok && r.chance(65)) as u64;
    let ztst = [0, 1, 1, 2, 2, 2, 3, 3, 3, 3][r.below(10) as usize];
    gs.write_reg(
        reg::TEST_1,
        ate | r.below(8) << 1 | aref << 4 | r.below(4) << 12 | zte << 16 | ztst << 17,
    );
    // Z format; ZMSK (bit 32) on a quarter of them.
    let zpsm = [0u64, 1, 2, 0xA][r.below(4) as usize];
    gs.write_reg(reg::ZBUF_1, ZBP2 | zpsm << 24 | (r.chance(25) as u64) << 32);
    (abe, aref)
}

fn texture2(r: &mut Rng, gs: &mut Gs, cfg: Cfg) {
    let tpsm = if cfg.indexed {
        ALL_PSM[r.below(13) as usize]
    } else {
        COLOUR_PSM[r.below(4) as usize]
    };
    let (tw, th) = (r.range(2, 8) as u64, r.range(2, 8) as u64);
    let cbp = CBP2 + 32 * r.below(8);
    let cpsm = [0u64, 2, 0xA][r.below(3) as usize];
    let csa = r.below(32);
    let cld = [1u64, 1, 1, 1, 0, 2, 3, 4, 5][r.below(9) as usize];
    gs.write_reg(
        reg::TEX0_1,
        TBP2 | 4 << 14
            | tpsm << 20
            | tw << 26
            | th << 30
            | r.below(2) << 34
            | r.below(4) << 35
            | cbp << 37
            | cpsm << 51
            | csa << 56
            | cld << 61,
    );
    let (wms, wmt) = (r.below(4), r.below(4));
    let lo = |r: &mut Rng| r.below(1 << 8);
    gs.write_reg(
        reg::CLAMP_1,
        wms | wmt << 2 | lo(r) << 4 | lo(r) << 14 | lo(r) << 24 | lo(r) << 34,
    );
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

/// Draws `n` random primitives centred in `cx` x `cy` (window coordinates);
/// `textured` allows textures (never in render-to-texture draws).
fn prims2(
    r: &mut Rng,
    gs: &mut Gs,
    sc: &Sc,
    n: usize,
    cfg: Cfg,
    (cx, cy): ((i32, i32), (i32, i32)),
    textured: bool,
) {
    let o = Opts {
        textured: false,
        stq: false,
    };
    for _ in 0..n {
        let prim = [0u64, 3, 4, 5, 6, 6][r.below(6) as usize];
        let tex = textured && prim != 0 && r.chance(cfg.tex_pct);
        if tex {
            texture2(r, gs, cfg);
        }
        let (abe, aref) = if cfg.blend {
            prim_state(r, gs, true)
        } else {
            (0, 0)
        };
        let attrs = prim | r.below(2) << 3 | (tex as u64) << 4 | abe << 6 | 1 << 8;
        gs.write_reg(reg::PRIM, attrs);
        let centre = (r.range(cx.0, cx.1), r.range(cy.0, cy.1));
        let verts = match prim {
            0 => 1,
            6 => 2,
            3 => 3,
            _ => r.range(3, 6) as usize,
        };
        // Z: random per vertex, from the pool per vertex, or flat (ties).
        let zmode = r.below(4);
        let flat = sc.pool[r.below(4) as usize] as u64;
        // Colour: random, or a fixed one whose alpha may equal AREF.
        let fixed = r.chance(30).then(|| {
            let a = if r.chance(60) { aref } else { r.below(256) };
            (r.next() as u32 & 0x00FF_FFFF) | (a as u32) << 24
        });
        for _ in 0..verts {
            let c = (centre.0 + r.range(-120, 120), centre.1 + r.range(-120, 120));
            let z = match zmode {
                0 => r.next() as u32 as u64,
                1 => sc.pool[r.below(4) as usize] as u64,
                _ => flat,
            };
            vertex(r, gs, c, o, z, fixed);
        }
    }
}

// --- transfers ---

/// (base in 64-word units, BW) of the areas transfers read and write.
fn area(r: &mut Rng) -> (u64, u64) {
    match r.below(5) {
        0 => (0, 10),
        1 => (ZBP2 * 32, 10),
        2 | 3 => (TBP2, 4),
        _ => (CBP2 + 32 * r.below(8), 1),
    }
}

fn upload(r: &mut Rng, gs: &mut Gs) {
    let (bp, bw) = area(r);
    let psm = if bw == 1 {
        COLOUR_PSM[r.below(3) as usize]
    } else {
        ALL_PSM[r.below(13) as usize]
    };
    let (x, y) = if bw == 1 {
        (r.range(0, 16), r.range(0, 16))
    } else {
        (r.range(0, 150), r.range(0, 150))
    };
    let (w, h) = if bw == 1 {
        (r.range(1, 32), r.range(1, 32))
    } else {
        (r.range(1, 70), r.range(1, 40))
    };
    gs.write_reg(reg::BITBLTBUF, bp << 32 | bw << 48 | psm << 56);
    gs.write_reg(reg::TRXPOS, (x as u64) << 32 | (y as u64) << 48);
    gs.write_reg(reg::TRXREG, w as u64 | (h as u64) << 32);
    gs.write_reg(reg::TRXDIR, 0);
    let bits = mem::bpp(psm as u8).unwrap() as i32 * w * h;
    let nq = ((bits + 127) / 128 + r.range(-1, 1)).max(1);
    for _ in 0..nq {
        let mut q = [0u8; 16];
        for b in q.iter_mut() {
            *b = r.next() as u8;
        }
        gs.image_qword(&q);
    }
}

fn copy(r: &mut Rng, gs: &mut Gs) {
    let overlap = r.chance(40);
    let (sb, sw) = area(r);
    let (db, dw) = if overlap { (sb, sw) } else { area(r) };
    let clut_area = |bw| bw == 1;
    let pick = |r: &mut Rng, bw| {
        if clut_area(bw) {
            COLOUR_PSM[r.below(3) as usize]
        } else {
            ALL_PSM[r.below(13) as usize]
        }
    };
    let sp = pick(r, sw);
    let dp = if overlap { sp } else { pick(r, dw) };
    let lim = |bw| if bw == 1 { 20 } else { 150 };
    let (sx, sy) = (r.range(0, lim(sw)), r.range(0, lim(sw)));
    let (dx, dy) = if overlap {
        ((sx + r.range(-6, 6)).max(0), (sy + r.range(-6, 6)).max(0))
    } else {
        (r.range(0, lim(dw)), r.range(0, lim(dw)))
    };
    let (w, h) = if sw == 1 || dw == 1 {
        (r.range(1, 24), r.range(1, 24))
    } else {
        (r.range(1, 90), r.range(1, 50))
    };
    gs.write_reg(
        reg::BITBLTBUF,
        sb | sw << 16 | sp << 24 | db << 32 | dw << 48 | dp << 56,
    );
    gs.write_reg(
        reg::TRXPOS,
        sx as u64 | (sy as u64) << 16 | (dx as u64) << 32 | (dy as u64) << 48 | r.below(4) << 59,
    );
    gs.write_reg(reg::TRXREG, w as u64 | (h as u64) << 32);
    gs.write_reg(reg::TRXDIR, 2);
}

/// Render-to-texture: a few untextured primitives into the texture area.
fn render_to_texture(r: &mut Rng, gs: &mut Gs, sc: &Sc, cfg: Cfg, saved: (u64, u64, u64)) {
    set_frame(r, gs, cfg, 4, TEX_FBP);
    let (x0, y0) = (r.range(0, 60) as u64, r.range(0, 60) as u64);
    let (x1, y1) = (x0 + r.range(30, 195) as u64, y0 + r.range(30, 195) as u64);
    gs.write_reg(reg::SCISSOR_1, x0 | x1 << 16 | y0 << 32 | y1 << 48);
    let n = r.range(1, 3) as usize;
    prims2(r, gs, sc, n, cfg, ((20, 230), (20, 230)), false);
    gs.write_reg(reg::FRAME_1, saved.0);
    gs.write_reg(reg::SCISSOR_1, saved.1);
    gs.write_reg(reg::TEST_1, saved.2);
}

fn scene2(r: &mut Rng, gs: &mut Gs, sc: &Sc, cfg: Cfg, steps: usize, xfers: bool) {
    let full = ((-40, 680), (-40, 480));
    for _ in 0..steps {
        match if xfers { r.below(10) } else { 0 } {
            0..=3 => {
                let n = r.range(1, 3) as usize;
                prims2(r, gs, sc, n, cfg, full, true);
            }
            4 | 5 => upload(r, gs),
            6 | 7 => copy(r, gs),
            _ => {
                let g = |a: u8| gs.regs[a as usize];
                let saved = (g(reg::FRAME_1), g(reg::SCISSOR_1), g(reg::TEST_1));
                render_to_texture(r, gs, sc, cfg, saved);
            }
        }
    }
}

fn run2(seed: u64, scenes: usize, cfg: Cfg, steps: usize, xfers: bool) -> Option<Stats> {
    harness(
        seed,
        scenes,
        true,
        |r, gs| setup2(r, gs, cfg),
        |r, gs, sc| scene2(r, gs, sc, cfg, steps, xfers),
    )
}

#[test]
fn blended_and_tested_scenes_match_bit_for_bit() {
    let cfg = Cfg {
        blend: true,
        any_frame: false,
        indexed: false,
        tex_pct: 50,
    };
    if let Some(st) = run2(0xB1E4_D0FF_7E57_0001, 10, cfg, 16, false) {
        assert!(
            st.changed > 10_000,
            "scenes drew too little: {}",
            st.changed
        );
    }
}

#[test]
fn indexed_textures_match_bit_for_bit() {
    let cfg = Cfg {
        blend: false,
        any_frame: false,
        indexed: true,
        tex_pct: 100,
    };
    if let Some(st) = run2(0x1D3C_0DED_7E57_0002, 10, cfg, 16, false) {
        assert!(
            st.changed > 10_000,
            "scenes drew too little: {}",
            st.changed
        );
        assert!(st.cluts > 20, "too few CLUT loads: {}", st.cluts);
    }
}

#[test]
fn transfers_between_draws_match_bit_for_bit() {
    let cfg = Cfg {
        blend: true,
        any_frame: false,
        indexed: true,
        tex_pct: 70,
    };
    if let Some(st) = run2(0x7A4F_E125_7E57_0003, 10, cfg, 24, true) {
        assert!(
            st.changed > 10_000,
            "scenes drew too little: {}",
            st.changed
        );
        assert!(st.images > 10, "no uploads: {}", st.images);
        assert!(st.copies > 10, "no copies: {}", st.copies);
        assert!(st.cluts > 10, "no CLUT loads: {}", st.cluts);
    }
}

#[test]
fn every_frame_format_matches_bit_for_bit() {
    let cfg = Cfg {
        blend: true,
        any_frame: true,
        indexed: true,
        tex_pct: 60,
    };
    if let Some(st) = run2(0xF4A3_E000_7E57_0004, 14, cfg, 12, false) {
        assert!(
            st.changed > 10_000,
            "scenes drew too little: {}",
            st.changed
        );
    }
}

// ---------------------------------------------------------------------------
// D82: the GS in hardware replay mode, flushed by `HwGs` at random chunk
// boundaries, must end with exactly the software renderer's VRAM and CLUT.

/// One Vulkan device for the whole test binary's `HwGs` users.
fn static_gpu() -> Option<&'static Gpu> {
    static GPU: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    let addr = GPU.get_or_init(|| gpu().map(|g| Box::leak(Box::new(g)) as *const Gpu as usize));
    // SAFETY: the pointer comes from a leaked Box that is never freed.
    addr.map(|a| unsafe { &*(a as *const Gpu) })
}

fn hw_replay_run(seed: u64, cfg: Cfg, steps: usize, flush_pct: u64) -> Option<u64> {
    let gpu = static_gpu()?;
    let (mut a, mut b) = (Gs::default(), Gs::default());
    let (mut ra, mut rb, mut rc) = (Rng(seed), Rng(seed), Rng(seed ^ 0x5EED));
    let sca = setup2(&mut ra, &mut a, cfg);
    let scb = setup2(&mut rb, &mut b, cfg);
    let mut hw = pc_port_gpu_vk::hwgs::HwGs::with_gpu(gpu).unwrap();
    hw.attach(&mut b).unwrap();
    assert!(b.hw_replay());
    let mut flushes = 0;
    for _ in 0..steps {
        scene2(&mut ra, &mut a, &sca, cfg, 1, true);
        scene2(&mut rb, &mut b, &scb, cfg, 1, true);
        if rc.chance(flush_pct) {
            hw.flush(&mut b).unwrap();
            flushes += 1;
        }
    }
    hw.flush(&mut b).unwrap();
    assert_eq!(a.prims_drawn, b.prims_drawn);
    let diff = a.vram.iter().zip(&b.vram).filter(|(x, y)| x != y).count();
    assert_eq!(diff, 0, "seed {seed:#x}: {diff} VRAM words differ");
    assert_eq!(a.clut, b.clut, "seed {seed:#x}: CLUT differs");
    assert!(hw.stats.drawn > 0 && hw.stats.dropped == 0);
    Some(flushes)
}

#[test]
fn hw_replay_mode_matches_software_across_chunks() {
    let cfg = Cfg {
        blend: true,
        any_frame: false,
        indexed: true,
        tex_pct: 70,
    };
    for k in 0..6u64 {
        // Long chunks (uploads after draws in one chunk) and short ones.
        let pct = [5, 30, 90][k as usize % 3];
        if hw_replay_run(0xD82_0000 + k, cfg, 40, pct).is_none() {
            return;
        }
    }
}

#[test]
fn hw_replay_mode_refuses_scaling() {
    let mut gs = Gs::default();
    gs.set_scale(2).unwrap();
    assert!(gs.set_hw_replay(true).is_err());
    let mut gs = Gs::default();
    gs.set_hw_replay(true).unwrap();
    assert!(gs.set_scale(2).is_err());
    assert!(gs.set_scale(1).is_ok());
    // Kicks are recorded, not drawn.
    gs.write_reg(reg::FRAME_1, 10 << 16);
    gs.write_reg(reg::SCISSOR_1, 639 << 16 | 447 << 48);
    gs.write_reg(reg::PRIM, 6);
    gs.write_reg(reg::RGBAQ, 0xFF);
    gs.write_reg(reg::XYZ2, 0);
    gs.write_reg(reg::XYZ2, (64 << 4) | (64 << 4) << 16);
    assert!(gs.vram.iter().all(|&w| w == 0));
    assert_eq!(gs.record.as_ref().map(Vec::len), Some(1));
    gs.set_hw_replay(false).unwrap();
    assert!(gs.record.is_none());
}
