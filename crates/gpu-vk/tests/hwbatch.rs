// SPDX-License-Identifier: GPL-3.0-or-later
//! Replay speed and batching of the Vulkan GS renderer (D86).
//!
//! A synthetic TyraCraft-like op stream (per chunk: a clear, a texture and a
//! CLUT upload, CLUT loads, thousands of small textured, depth-tested
//! triangles and blended sprites) is drawn by the software `Gs` and by a `Gs`
//! in hardware replay mode flushed through `HwGs`; VRAM and CLUT must match
//! word for word. `replay_bench` (ignored) prints submits, dispatches and
//! wall time: `cargo test --release -p pc-port-gpu-vk --test hwbatch --
//! --ignored --nocapture`. Skipped without Vulkan unless
//! `PCPORT_REQUIRE_VULKAN=1`.

use pc_port_gpu_ps2::{reg, Gs};
use pc_port_gpu_vk::hwgs::HwGs;
use pc_port_gpu_vk::{Gpu, VkError};

fn static_gpu() -> Option<&'static Gpu> {
    static GPU: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    let addr = GPU.get_or_init(|| match Gpu::headless() {
        Ok(g) => Some(Box::leak(Box::new(g)) as *const Gpu as usize),
        Err(e @ (VkError::NoLoader(_) | VkError::NoDevice(_))) => {
            if std::env::var("PCPORT_REQUIRE_VULKAN").as_deref() == Ok("1") {
                panic!("Vulkan required but unavailable: {e}");
            }
            eprintln!("skipped: {e}");
            None
        }
        Err(e) => panic!("{e}"),
    });
    // SAFETY: the pointer comes from a leaked Box that is never freed.
    addr.map(|a| unsafe { &*(a as *const Gpu) })
}

/// The tests share one device and its single command buffer: one at a time.
fn gpu_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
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
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
}

/// XYOFFSET (12.4): window coordinates = pixel + 2048.
const OFF: u64 = 2048 * 16;
/// Z buffer page (word 0x80000), texture atlas (word 0xD0000, 256 wide),
/// CLUT pages (word 0xE8000 + 2048 k).
const ZBP: u64 = 0x100;
const TBP: u64 = 0x3400;
const CBP: u64 = 0x3A00;
const ZTEST_GEQUAL: u64 = 1 << 16 | 2 << 17;

fn setup(r: &mut Rng, gs: &mut Gs) {
    for w in gs.vram.iter_mut() {
        *w = r.next() as u32;
    }
    gs.write_reg(reg::FRAME_1, 10 << 16);
    gs.write_reg(reg::ZBUF_1, ZBP | 1 << 24); // Z24
    gs.write_reg(reg::XYOFFSET_1, OFF | OFF << 32);
    gs.write_reg(reg::SCISSOR_1, 639 << 16 | 447 << 48);
    gs.write_reg(reg::TEXA, 0x80 << 32);
    gs.write_reg(reg::TEX1_1, 0);
    gs.write_reg(reg::CLAMP_1, 0);
}

fn xyz(gs: &mut Gs, x: u64, y: u64, z: u64) {
    gs.write_reg(reg::XYZ2, (OFF + x) | (OFF + y) << 16 | z << 32);
}

/// Host→local upload of `w` × `h` random pixels in `psm` at (x, y).
fn upload(
    r: &mut Rng,
    gs: &mut Gs,
    bp: u64,
    bw: u64,
    psm: u64,
    (x, y, w, h): (u64, u64, u64, u64),
) {
    gs.write_reg(reg::BITBLTBUF, bp << 32 | bw << 48 | psm << 56);
    gs.write_reg(reg::TRXPOS, x << 32 | y << 48);
    gs.write_reg(reg::TRXREG, w | h << 32);
    gs.write_reg(reg::TRXDIR, 0);
    let bits = if psm == 0x13 { 8 } else { 32 } * w * h;
    for _ in 0..bits.div_ceil(128) {
        let mut q = [0u8; 16];
        for b in q.iter_mut() {
            *b = r.next() as u8;
        }
        gs.image_qword(&q);
    }
}

/// TEX0 of an indexed (PSMT8, 64×64) atlas tile with CLUT page `k`; `cld`
/// 1 loads the CLUT.
fn tex0_t8(tile: u64, k: u64, cld: u64) -> u64 {
    let tbp = TBP + (tile % 4) * 32; // 64 pixels to the right per tile (8-bit pages are 128 wide)
    tbp | 4 << 14 | 0x13 << 20 | 6 << 26 | 6 << 30 | 1 << 34 | (CBP + 32 * k) << 37 | cld << 61
}

/// What one chunk looks like.
#[derive(Clone, Copy)]
struct Shape {
    prims: usize,
    /// Percentage of the primitives that are blended 2D sprites.
    sprite_pct: u64,
    /// Primitives between CLUT switches (each switch is a CLUT load).
    clut_every: usize,
}

const TYRA: Shape = Shape {
    prims: 2000,
    sprite_pct: 30,
    clut_every: 64,
};

/// One TyraCraft-like chunk.
fn chunk(r: &mut Rng, gs: &mut Gs, s: Shape) {
    // Clear: an untextured full-screen sprite writing colour and Z = 0.
    gs.write_reg(reg::TEST_1, 1 << 16 | 1 << 17);
    gs.write_reg(reg::PRIM, 6);
    gs.write_reg(reg::RGBAQ, 0x8040_2010);
    xyz(gs, 0, 0, 0);
    xyz(gs, 640 * 16, 448 * 16, 0);
    // A new texture tile and a new CLUT page.
    let t = r.below(4);
    upload(r, gs, TBP, 4, 0x13, (64 * t, 0, 64, 64));
    let cbp = CBP + 32 * r.below(4);
    upload(r, gs, cbp, 1, 0, (0, 0, 16, 16));
    let mut k = 0;
    for i in 0..s.prims {
        if i % s.clut_every == 0 {
            k = (k + 1 + r.below(3)) % 4;
            gs.write_reg(reg::TEX0_1, tex0_t8(r.below(4), k, 1));
        }
        if r.chance(s.sprite_pct) {
            // HUD/font sprite: 8×8, FST, blended, no depth test.
            gs.write_reg(reg::TEST_1, 0);
            gs.write_reg(reg::ALPHA_1, 1 << 2 | 1 << 6); // (Cs - Cd) * As + Cd
            gs.write_reg(reg::PRIM, 6 | 1 << 4 | 1 << 6 | 1 << 8);
            let (x, y) = (r.below(632) * 16, r.below(440) * 16);
            let (u, v) = (r.below(56) * 16, r.below(56) * 16);
            gs.write_reg(reg::RGBAQ, 0x4080_8080);
            gs.write_reg(reg::UV, u | v << 16);
            xyz(gs, x, y, 0);
            gs.write_reg(reg::UV, (u + 128) | (v + 128) << 16);
            xyz(gs, x + 128, y + 128, 0);
        } else {
            // A block face: two depth-tested, Gouraud, FST triangles in a
            // 16-pixel cell, Z per face.
            gs.write_reg(reg::TEST_1, ZTEST_GEQUAL);
            gs.write_reg(reg::PRIM, 4 | 1 << 3 | 1 << 4 | 1 << 8); // strip
            let (cx, cy) = (r.below(39) * 16 + r.below(8), r.below(27) * 16 + r.below(8));
            let z = 0x1000 + r.below(0x10000);
            let (u, v) = (r.below(48) * 16, r.below(48) * 16);
            for (dx, dy) in [(0, 0), (16, 0), (0, 16), (16, 16)] {
                gs.write_reg(
                    reg::RGBAQ,
                    0x8000_0000 | (r.next() as u32 & 0x7F7F7F) as u64,
                );
                gs.write_reg(reg::UV, (u + dx * 16) | (v + dy * 16) << 16);
                xyz(gs, (cx + dx) * 16, (cy + dy) * 16, z);
            }
        }
    }
}

/// Replays `chunks` chunks on the GPU and in software, checks they match,
/// returns the renderer's stats and the replay wall time per flush (ms).
fn replay(
    seed: u64,
    chunks: usize,
    s: Shape,
    batching: bool,
) -> Option<(pc_port_gpu_vk::hwgs::HwGsStats, f64)> {
    let _lock = gpu_lock();
    let gpu = static_gpu()?;
    let (mut a, mut b) = (Gs::default(), Gs::default());
    let (mut ra, mut rb) = (Rng(seed), Rng(seed));
    setup(&mut ra, &mut a);
    setup(&mut rb, &mut b);
    let mut hw = HwGs::with_gpu(gpu).unwrap();
    hw.attach(&mut b).unwrap();
    hw.set_batching(batching);
    let mut ms = 0.0;
    for _ in 0..chunks {
        chunk(&mut ra, &mut a, s);
        chunk(&mut rb, &mut b, s);
        let t = std::time::Instant::now();
        hw.flush(&mut b).unwrap();
        ms += t.elapsed().as_secs_f64() * 1e3;
    }
    assert_eq!(a.prims_drawn, b.prims_drawn);
    let diff = a.vram.iter().zip(&b.vram).filter(|(x, y)| x != y).count();
    assert_eq!(diff, 0, "seed {seed:#x}: {diff} VRAM words differ");
    assert_eq!(a.clut, b.clut, "seed {seed:#x}: CLUT differs");
    Some((hw.stats, ms / chunks as f64))
}

#[test]
#[ignore = "benchmark: run with --release --ignored --nocapture"]
fn replay_bench() {
    for batching in [true, false] {
        let chunks = 6;
        let Some((st, ms)) = replay(0xBE4C_0001, chunks, TYRA, batching) else {
            return;
        };
        let f = st.flushes as f64;
        println!(
        "replay bench (batching {batching}, {} prims/chunk, CLUT load every {}): per flush {:.1} submits, {:.1} dispatches, \
         {:.1} drawn, {:.1} skipped; {:.2} ms wall ({:.2} ms GPU submit+wait, {:.2} ms CPU)",
        TYRA.prims,
        TYRA.clut_every,
        st.submits as f64 / f,
        st.dispatches as f64 / f,
        st.drawn as f64 / f,
        st.skipped as f64 / f,
        ms,
        st.gpu_ns as f64 / 1e6 / f,
        st.draw_ns.saturating_sub(st.gpu_ns) as f64 / 1e6 / f,
    );
    }
}

#[test]
fn tyra_like_chunks_match_software() {
    let s = Shape {
        prims: 300,
        sprite_pct: 30,
        clut_every: 40,
    };
    if let Some((st, _)) = replay(0x071A_C4AF, 3, s, true) {
        assert!(st.drawn > 600, "drew too little: {}", st.drawn);
    }
}

// ---------------------------------------------------------------------------
// Batched replay == one record per dispatch == software renderer.

use pc_port_gpu_ps2::GsOp;
use pc_port_gpu_vk::hwraster::{HwRaster, HwReport};

/// Replays the ops `body` records on top of the VRAM/CLUT `prep` leaves,
/// batched and unbatched; both must equal the software renderer exactly.
/// Returns (batched, unbatched) reports.
fn three_way(
    seed: u64,
    prep: impl Fn(&mut Rng, &mut Gs),
    body: impl Fn(&mut Rng, &mut Gs),
) -> Option<(HwReport, HwReport)> {
    let _lock = gpu_lock();
    let gpu = static_gpu()?;
    let mut hw = HwRaster::new(gpu).unwrap();
    let mut r = Rng(seed);
    let mut gs = Gs::default();
    prep(&mut r, &mut gs);
    let (before, clut0) = (gs.vram.clone(), gs.clut.clone());
    gs.record = Some(Vec::new());
    body(&mut r, &mut gs);
    let ops = gs.record.take().unwrap();
    let mut reps = Vec::new();
    for batching in [true, false] {
        hw.set_batching(batching);
        let (mut vram, mut clut) = (before.clone(), clut0.clone());
        let rep = hw.draw(&mut vram, &mut clut, &ops).unwrap();
        let d: Vec<usize> = (0..vram.len()).filter(|&w| vram[w] != gs.vram[w]).collect();
        if let Some(&w) = d.first() {
            panic!(
                "batching {batching}: {} words differ, first at {w:#x}: gpu {:#010x} ref {:#010x} (before {:#010x})",
                d.len(),
                vram[w],
                gs.vram[w],
                before[w]
            );
        }
        assert_eq!(clut, gs.clut, "batching {batching}: CLUT differs");
        reps.push(rep);
    }
    let changed = (0..before.len())
        .filter(|&w| before[w] != gs.vram[w])
        .count();
    assert!(changed > 20_000, "scene drew too little: {changed}");
    let unbatched = reps.pop().unwrap();
    Some((reps.pop().unwrap(), unbatched))
}

fn sprite(gs: &mut Gs, (x, y, w, h): (u64, u64, u64, u64), rgba: u64, z: u64) {
    gs.write_reg(reg::RGBAQ, rgba);
    gs.write_reg(reg::UV, 0);
    xyz(gs, x * 16, y * 16, z);
    gs.write_reg(reg::UV, (w * 16) | (h * 16) << 16);
    xyz(gs, (x + w) * 16, (y + h) * 16, z);
}

/// Texture/render target area: 256 wide CT32 at page 0x1A0 (word 0xD0000).
const RT_FBP: u64 = 0x1A0;

fn mixed_scene(r: &mut Rng, gs: &mut Gs) {
    gs.write_reg(reg::ALPHA_1, 1 << 2 | 1 << 6);
    for round in 0..3 {
        // Non-overlapping blended sprites on a grid (one batch).
        gs.write_reg(reg::TEST_1, ZTEST_GEQUAL);
        gs.write_reg(reg::PRIM, 6 | 1 << 6);
        for i in 0..200 {
            let (x, y) = ((i % 40) * 16, (i / 40) * 16 + round * 100);
            let z = [0x100, 0x8000, 0x10000][r.below(3) as usize];
            sprite(gs, (x, y, 12, 12), r.next() & 0xFFFF_FFFF, z);
        }
        // Overlapping, depth-tested, blended Gouraud triangles with Z ties.
        for _ in 0..150 {
            gs.write_reg(reg::PRIM, 3 | 1 << 3 | (r.below(2)) << 6);
            let (cx, cy) = (r.below(600), r.below(420));
            let z = [0x100, 0x8000, 0x10000][r.below(3) as usize];
            for _ in 0..3 {
                gs.write_reg(reg::RGBAQ, r.next() & 0xFFFF_FFFF);
                xyz(
                    gs,
                    (cx + r.below(60)) * 16 + r.below(16),
                    (cy + r.below(60)) * 16,
                    z,
                );
            }
        }
        // Render to texture, then sample it (must see the new texels).
        gs.write_reg(reg::FRAME_1, RT_FBP | 4 << 16);
        gs.write_reg(reg::TEST_1, 0);
        gs.write_reg(reg::PRIM, 6);
        for _ in 0..4 {
            let (x, y) = (r.below(48), r.below(48));
            sprite(gs, (x, y, 16, 16), r.next() & 0xFFFF_FFFF, 0);
        }
        gs.write_reg(reg::FRAME_1, 10 << 16);
        gs.write_reg(
            reg::TEX0_1,
            (RT_FBP * 32) | 4 << 14 | 6 << 26 | 6 << 30 | 1 << 34,
        );
        gs.write_reg(reg::PRIM, 6 | 1 << 4 | 1 << 8);
        for _ in 0..20 {
            sprite(gs, (r.below(600), r.below(400), 32, 32), 0x8080_8080, 0);
        }
        // CLUT upload + load, indexed sprites (the atlas is random VRAM).
        let k = r.below(4);
        upload(r, gs, CBP + 32 * k, 1, 0, (0, 0, 16, 16));
        gs.write_reg(reg::TEX0_1, tex0_t8(r.below(4), k, 1));
        for _ in 0..30 {
            sprite(gs, (r.below(600), r.below(400), 24, 24), 0x8080_8080, 0);
        }
        // A copy that can run in parallel and one that cannot (overlap).
        gs.write_reg(reg::BITBLTBUF, 10 << 16 | (RT_FBP * 32) << 32 | 4 << 48);
        gs.write_reg(
            reg::TRXPOS,
            (r.below(100) << 32) | r.below(100) << 48 | 7 | 9 << 16,
        );
        gs.write_reg(reg::TRXREG, 40 | 30 << 32);
        gs.write_reg(reg::TRXDIR, 2);
        gs.write_reg(reg::BITBLTBUF, 10 << 16 | 10 << 48);
        gs.write_reg(reg::TRXPOS, 100 | 50 << 16 | 104 << 32 | 53 << 48);
        gs.write_reg(reg::TRXREG, 60 | 20 << 32);
        gs.write_reg(reg::TRXDIR, 2);
    }
}

#[test]
fn batched_replay_equals_unbatched_and_software() {
    let Some((b, u)) = three_way(0x0BA7_C4ED, setup, mixed_scene) else {
        return;
    };
    assert_eq!((b.drawn, b.records), (u.drawn, u.records));
    assert_eq!(b.cpu_copies, 3, "one order-dependent copy per round");
    // One submission before each CPU copy; the scene ends with one.
    assert_eq!(b.submits, 3);
    assert_eq!(u.dispatches, u.records);
    assert!(
        b.dispatches * 10 < u.dispatches,
        "batched {} vs unbatched {} dispatches",
        b.dispatches,
        u.dispatches
    );
}

#[test]
fn tyra_like_ops_equal_unbatched_and_software() {
    let s = Shape {
        prims: 400,
        sprite_pct: 40,
        clut_every: 50,
    };
    let Some((b, u)) = three_way(0x071A_0002, setup, |r, gs| chunk(r, gs, s)) else {
        return;
    };
    assert_eq!(b.submits, 1);
    assert!(b.dispatches * 10 < u.dispatches);
}

#[test]
fn non_overlapping_sprites_need_few_dispatches_and_one_submit() {
    let n = 1000;
    let Some((b, u)) = three_way(0x0005_9A1E, setup, |r, gs| {
        gs.write_reg(reg::TEST_1, 0);
        gs.write_reg(reg::ALPHA_1, 1 << 2 | 1 << 6);
        gs.write_reg(reg::PRIM, 6 | 1 << 6);
        for i in 0..n {
            let (x, y) = ((i % 50) * 12, (i / 50) * 12);
            sprite(gs, (x, y, 10, 10), r.next() & 0xFFFF_FFFF, 0);
        }
    }) else {
        return;
    };
    assert_eq!(b.drawn, n as usize);
    assert_eq!(b.submits, 1);
    assert_eq!(b.dispatches, 1, "all sprites in one batch");
    assert_eq!(u.dispatches, n as usize);
}

#[test]
fn ops_kinds_are_counted() {
    // Sanity check of the op mix the scenes above produce.
    let mut r = Rng(1);
    let mut gs = Gs::default();
    setup(&mut r, &mut gs);
    gs.record = Some(Vec::new());
    mixed_scene(&mut r, &mut gs);
    let ops = gs.record.take().unwrap();
    let n = |f: fn(&GsOp) -> bool| ops.iter().filter(|o| f(o)).count();
    assert_eq!(n(|o| matches!(o, GsOp::Copy { .. })), 6);
    assert_eq!(n(|o| matches!(o, GsOp::Clut { .. })), 3);
    assert!(n(|o| matches!(o, GsOp::Image { .. })) >= 3);
}
