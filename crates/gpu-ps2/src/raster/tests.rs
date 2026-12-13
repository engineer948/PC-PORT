// SPDX-License-Identifier: GPL-3.0-or-later
//! Differential tests of the optimised rasterizer against `reference.rs`
//! (the pre-D78 implementation): the whole of VRAM (and the rest of the GS
//! state) must be bit-identical after any sequence of primitives.

use super::reference;
use crate::{mem, reg, Gs, Vertex};

/// xorshift64* — fixed seeds, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// Uniform in 0..n.
    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 11) % n.max(1)
    }
    /// Uniform in lo..=hi.
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + self.below((hi - lo + 1) as u64) as i64
    }
    fn chance(&mut self, one_in: u64) -> bool {
        self.below(one_in) == 0
    }
    fn pick<T: Copy>(&mut self, v: &[T]) -> T {
        v[self.below(v.len() as u64) as usize]
    }
    fn f(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * (self.below(1 << 24) as f32 / (1u32 << 24) as f32)
    }
}

#[derive(Clone, Copy)]
enum Prim {
    Point(Vertex),
    Line(Vertex, Vertex, bool),
    Sprite(Vertex, Vertex),
    Tri([Vertex; 3], bool),
}

fn vertex_in(r: &mut Rng, mode: u64, span: i64) -> (i32, i32) {
    match mode {
        0 => (
            r.range(-20 * 16, (span + 20) * 16) as i32,
            r.range(-20 * 16, (span + 20) * 16) as i32,
        ),
        // Whole 12.4 range of the GS (16-bit register minus offset).
        1 => (
            r.range(-(1 << 17), 1 << 17) as i32,
            r.range(-(1 << 17), 1 << 17) as i32,
        ),
        // On pixel centres, so that top-left ties happen all the time.
        2 => (
            16 * r.range(-2, span / 3) as i32,
            16 * r.range(-2, span / 3) as i32,
        ),
        _ => (
            r.range(-300, 600) as i32,
            r.range(-300, 600) as i32, // tiny, around the origin pixel
        ),
    }
}

fn uv(r: &mut Rng) -> i32 {
    let n = if r.chance(4) { 1 << 14 } else { 16 * 80 };
    r.below(n) as i32
}

fn vertex(r: &mut Rng, x: i32, y: i32, zmode: u64) -> Vertex {
    let z = match zmode {
        0 => r.next() as u32,
        1 => r.below(1 << 24) as u32,
        2 => r.below(70000) as u32,
        _ => 0x1234_5678,
    };
    let mut rgba = (r.next() as u32).to_le_bytes();
    if r.chance(4) {
        rgba[3] = r.pick(&[0, 0x40, 0x80, 0xFF]);
    }
    let opts = [1.0, r.f(0.1, 4.0), r.f(-2.0, 2.0), 0.0, 1.0];
    let q = r.pick(&opts);
    let st = |r: &mut Rng| -> f32 {
        match r.below(12) {
            0 => f32::NAN,
            1 if r.chance(4) => f32::INFINITY,
            2 if r.chance(4) => 1e30,
            _ => r.f(-0.5, 2.0),
        }
    };
    Vertex {
        x,
        y,
        rgba,
        u: uv(r),
        v: uv(r),
        stq: [st(r).to_bits(), st(r).to_bits(), q.to_bits()],
        z,
    }
}

fn prim(r: &mut Rng, span: i64) -> Prim {
    let mode = r.below(4);
    let zmode = r.below(4);
    let mut vs = [(0, 0); 3];
    let sliver = r.chance(5);
    for p in vs.iter_mut() {
        *p = vertex_in(r, mode, span);
    }
    if sliver {
        // Near-degenerate: third vertex (almost) on the line of the first two.
        let (a, b) = (vs[0], vs[1]);
        let k = r.range(-2, 3);
        vs[2] = (
            a.0 + (b.0 - a.0) * k as i32 / 2 + r.range(-1, 1) as i32,
            a.1 + (b.1 - a.1) * k as i32 / 2 + r.range(-1, 1) as i32,
        );
    } else if r.chance(12) {
        vs[2] = vs[r.below(2) as usize]; // exactly degenerate
    }
    let v = vs.map(|(x, y)| vertex(r, x, y, zmode));
    match r.below(10) {
        0 => Prim::Point(v[0]),
        1 => Prim::Line(v[0], v[1], r.chance(2)),
        2..=4 => Prim::Sprite(v[0], v[1]),
        _ => Prim::Tri(v, r.chance(2)),
    }
}

/// A random register state in `gs` (both contexts) and a random primitive list.
fn scene(seed: u64) -> (Gs, Vec<Prim>, usize) {
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut gs = Gs::default();
    for w in gs.vram.iter_mut() {
        *w = r.next() as u32;
    }
    for c in gs.clut.iter_mut() {
        *c = r.next() as u32;
    }
    let span = r.pick(&[8, 24, 64, 128]);
    for ctxt in 0..2usize {
        let psm = r.pick(&[0u64, 0, 0, 1, 2, 0x0A, 0x30, 0x31, 0x13]);
        let mask = match r.below(4) {
            0 => 0,
            1 => 0xFF00_0000,
            2 => r.next() as u32,
            _ => 0,
        } as u64;
        gs.regs[reg::FRAME_1 as usize + ctxt] =
            r.below(8) | (r.range(1, 12) as u64) << 16 | psm << 24 | mask << 32;
        let (x0, y0) = (r.below(span as u64 / 2), r.below(span as u64 / 2));
        let (x1, y1) = (x0 + r.below(span as u64 + 8), y0 + r.below(span as u64 + 8));
        let (x0, x1) = if r.chance(20) { (x1, x0) } else { (x0, x1) };
        gs.regs[reg::SCISSOR_1 as usize + ctxt] = x0 | x1 << 16 | y0 << 32 | y1 << 48;
        let tpsm = r.pick(&[
            0u64, 0, 1, 2, 0x0A, 0x13, 0x14, 0x1B, 0x24, 0x2C, 0x30, 0x31, 0x32, 0x3A, 0x05,
        ]);
        let tex0 = r.below(64)
            | (r.range(1, 6) as u64) << 14
            | tpsm << 20
            | r.below(9) << 26
            | r.below(9) << 30
            | r.below(2) << 34
            | r.below(4) << 35
            | r.pick(&[0u64, 2, 0x0A]) << 51
            | r.below(32) << 56;
        gs.regs[reg::TEX0_1 as usize + ctxt] = tex0;
        let tex1 = r.below(2) // LCM
            | r.below(4) << 2 // MXL
            | r.below(2) << 5 // MMAG
            | r.below(6) << 6 // MMIN
            | r.below(4) << 19 // L
            | r.below(1 << 12) << 32; // K
        gs.regs[reg::TEX1_1 as usize + ctxt] = tex1;
        gs.regs[reg::CLAMP_1 as usize + ctxt] = match r.below(3) {
            0 => r.next() & ((1 << 44) - 1),
            1 => r.below(4) | r.below(4) << 2, // plain modes, region fields 0
            _ => {
                r.below(16)
                    | r.below(60) << 4
                    | r.below(60) << 14
                    | r.below(60) << 24
                    | r.below(60) << 34
            }
        };
        gs.regs[reg::ALPHA_1 as usize + ctxt] = r.next();
        let test = r.below(2) // ATE
            | r.below(8) << 1
            | r.below(256) << 4
            | r.below(4) << 12
            | r.below(4) << 17; // ZTST; ZTE (bit 16) is set below
        gs.regs[reg::TEST_1 as usize + ctxt] = if r.chance(3) {
            test & !(1 << 16)
        } else {
            test | 1 << 16
        };
        gs.regs[reg::ZBUF_1 as usize + ctxt] =
            r.below(32) | r.pick(&[0u64, 1, 2, 10]) << 24 | r.below(2) << 32;
    }
    gs.regs[reg::TEXA as usize] = r.next() & 0x80FF_FF80_00FF;
    let n = r.range(6, 14) as usize;
    let prims = (0..n).map(|_| prim(&mut r, span)).collect();
    // PRIM attributes (PRMODECONT.AC = 1): IIP, TME, ABE, FST, CTXT.
    let attrs = r.below(2) << 3 | r.below(2) << 4 | r.below(2) << 6 | r.below(2) << 8;
    gs.regs[reg::PRIM as usize] = attrs;
    let ctxt = r.below(2) as usize;
    (gs, prims, ctxt)
}

fn run_ref(gs: &mut Gs, ctxt: usize, p: Prim) {
    match p {
        Prim::Point(a) => reference::point(gs, ctxt, a),
        Prim::Line(a, b, g) => reference::line(gs, ctxt, a, b, g),
        Prim::Sprite(a, b) => reference::sprite(gs, ctxt, a, b),
        Prim::Tri(v, g) => reference::triangle(gs, ctxt, v, g),
    }
}

fn run_new(gs: &mut Gs, ctxt: usize, p: Prim) {
    match p {
        Prim::Point(a) => super::point(gs, ctxt, a),
        Prim::Line(a, b, g) => super::line(gs, ctxt, a, b, g),
        Prim::Sprite(a, b) => super::sprite(gs, ctxt, a, b),
        Prim::Tri(v, g) => super::triangle(gs, ctxt, v, g),
    }
}

#[test]
fn random_differential_against_reference() {
    let mut drawn = 0;
    let mut changed = 0;
    let mut skipped = 0;
    for seed in 0..450 {
        let (base, prims, ctxt) = scene(seed);
        let (mut a, mut b) = (base.clone(), base.clone());
        for (i, p) in prims.iter().enumerate() {
            // Known pre-existing debug-only overflow in `bilinear` for
            // saturated coordinates (wraps in release): the oracle must stay
            // verbatim, so such a scene is skipped from that primitive on.
            let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_ref(&mut a, ctxt, *p)
            }));
            if ok.is_err() {
                skipped += 1;
                break;
            }
            run_new(&mut b, ctxt, *p);
            assert!(
                a.vram == b.vram && a.unsupported == b.unsupported,
                "seed {seed} primitive {i} diverged"
            );
            drawn += 1;
        }
        changed += (a.vram != base.vram) as u32;
    }
    assert!(skipped < 40, "{skipped} scenes hit the oracle's overflow");
    assert!(drawn > 3000, "{drawn} primitives");
    // Guard against a generator that never draws anything.
    assert!(changed > 200, "only {changed} scenes changed VRAM");
}

/// Exercises the top-left rule and slivers on a tiny scissor with every
/// vertex on a pixel centre or half a pixel off, and checks all of VRAM.
#[test]
fn random_triangles_on_pixel_grid_match_reference() {
    let mut r = Rng(0xC0FFEE);
    let mut base = Gs::default();
    base.regs[reg::FRAME_1 as usize] = 4 << 16;
    base.regs[reg::SCISSOR_1 as usize] = 15 << 16 | 15 << 48;
    let (mut a, mut b) = (base.clone(), base.clone());
    for i in 0..4000 {
        let mut v = [Vertex::default(); 3];
        for p in v.iter_mut() {
            let (x, y) = (r.range(-3, 18) as i32, r.range(-3, 18) as i32);
            let h = r.pick(&[0, 8, 0, 1]);
            *p = vertex(&mut r, x * 16 + h, y * 16 + h, 3);
        }
        let g = r.chance(2);
        reference::triangle(&mut a, 0, v, g);
        super::triangle(&mut b, 0, v, g);
        assert!(a.vram == b.vram, "triangle {i} diverged");
    }
}

#[test]
fn floor_i32_equals_floor_cast() {
    let mut r = Rng(5);
    let mut vals = vec![
        0.0,
        -0.0,
        0.5,
        -0.5,
        1.0,
        -1.0,
        2147483647.5,
        -2147483648.0,
        -2147483648.5,
        -2147483647.5,
        2147483648.0,
        1e300,
        -1e300,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -2147483647.000001,
        2147483647.999999,
        4503599627370496.5,
    ];
    for _ in 0..200_000 {
        let m = r.pick(&[1.0, 100.0, 1e6, 1e9, 4e9]);
        vals.push((r.f(-1.0, 1.0) as f64) * m);
        vals.push((r.range(-100000, 100000) as f64) / 16.0);
    }
    for c in vals {
        assert_eq!(super::floor_i32(c), c.floor() as i32, "{c}");
    }
}

#[test]
fn region_clamp_with_min_above_max_gives_max_instead_of_panicking() {
    // Guest-controlled CLAMP fields (D70): MINU > MAXU must not panic.
    assert_eq!(super::wrap(2, 5, 64, 30, 10), 10);
    assert_eq!(super::wrap(2, 40, 64, 30, 10), 10);
    assert_eq!(super::wrap(2, 5, 64, 10, 30), 10);
    assert_eq!(super::wrap(2, 20, 64, 10, 30), 20);
    assert_eq!(super::wrap(2, 40, 64, 10, 30), 30);
}

/// Old vs new on a fixed scene mix; run with
/// `cargo test --release -p pc-port-gpu-ps2 -- --ignored --nocapture bench_raster`.
#[test]
#[ignore]
fn bench_raster_old_vs_new() {
    use std::time::Instant;
    fn setup(textured: bool, bilinear: bool, depth: bool, blend: bool) -> Gs {
        let mut gs = Gs::default();
        let mut r = Rng(7);
        for w in gs.vram.iter_mut() {
            *w = r.next() as u32;
        }
        gs.regs[reg::FRAME_1 as usize] = 10 << 16; // 640 wide PSMCT32 at 0
        gs.regs[reg::SCISSOR_1 as usize] = 639 << 16 | 447 << 48;
        gs.regs[reg::ZBUF_1 as usize] = 200; // Z32 at word 200 * 2048
        gs.regs[reg::TEST_1 as usize] = if depth { 1 << 16 | 3 << 17 } else { 0 };
        // 256x256 PSMCT32 texture at 300 * 64 words, repeat.
        gs.regs[reg::TEX0_1 as usize] = 300 | 4 << 14 | 8 << 26 | 8 << 30 | 1 << 34;
        gs.regs[reg::TEX1_1 as usize] = (bilinear as u64) << 5 | 1;
        gs.regs[reg::ALPHA_1 as usize] = 1 << 2 | 1 << 6; // (Cs-Cd)*As+Cd
        gs.regs[reg::PRIM as usize] =
            1 << 3 | (textured as u64) << 4 | (blend as u64) << 6 | 1 << 8;
        gs
    }
    let mut r = Rng(99);
    let mut v = |x: i64, y: i64| Vertex {
        x: (x * 16) as i32,
        y: (y * 16) as i32,
        rgba: [100, 150, 200, 128],
        u: r.below(256 * 16) as i32,
        v: r.below(256 * 16) as i32,
        stq: [0; 3],
        z: r.next() as u32,
    };
    type Scene = (&'static str, bool, bool, bool, bool, Vec<Prim>);
    let mut scenes: Vec<Scene> = Vec::new();
    let big = (0..30)
        .map(|i| {
            let o = (i * 7) % 60;
            Prim::Tri([v(o, 5), v(600 + o, 20), v(300, 440)], true)
        })
        .collect();
    scenes.push((
        "large textured bilinear tris",
        true,
        true,
        false,
        false,
        big,
    ));
    let big_flat = (0..30)
        .map(|i| {
            let o = (i * 7) % 60;
            Prim::Tri([v(o, 5), v(600 + o, 20), v(300, 440)], true)
        })
        .collect();
    scenes.push((
        "large gouraud+depth+blend tris",
        false,
        false,
        true,
        true,
        big_flat,
    ));
    let small = (0..20000)
        .map(|i| {
            let (x, y) = ((i * 37) % 620, (i * 53) % 430);
            Prim::Tri([v(x, y), v(x + 12, y + 3), v(x + 4, y + 14)], i % 2 == 0)
        })
        .collect();
    scenes.push(("small textured tris", true, false, false, false, small));
    let sm2 = (0..20000)
        .map(|i| {
            let (x, y) = ((i * 37) % 620, (i * 53) % 430);
            Prim::Tri([v(x, y), v(x + 12, y + 3), v(x + 4, y + 14)], i % 2 == 0)
        })
        .collect();
    scenes.push(("small gouraud+depth tris", false, false, true, false, sm2));
    let clears = (0..20)
        .map(|_| Prim::Sprite(v(0, 0), v(640, 448)))
        .collect();
    scenes.push((
        "full-screen sprite clears",
        false,
        false,
        false,
        false,
        clears,
    ));
    let tsp = (0..10)
        .map(|_| Prim::Sprite(v(0, 0), v(640, 448)))
        .collect();
    scenes.push((
        "full-screen textured+blend sprites",
        true,
        true,
        false,
        true,
        tsp,
    ));
    let (mut told, mut tnew) = (0.0, 0.0);
    for (name, tex, bil, depth, blend, prims) in scenes {
        let base = setup(tex, bil, depth, blend);
        let (mut a, mut b) = (base.clone(), base.clone());
        let t0 = Instant::now();
        for p in &prims {
            run_ref(&mut a, 0, *p);
        }
        let old = t0.elapsed().as_secs_f64();
        let t1 = Instant::now();
        for p in &prims {
            run_new(&mut b, 0, *p);
        }
        let new = t1.elapsed().as_secs_f64();
        assert!(a.vram == b.vram, "{name}: diverged");
        println!(
            "{name:38} old {:8.1} ms  new {:8.1} ms  x{:.2}",
            old * 1e3,
            new * 1e3,
            old / new
        );
        told += old;
        tnew += new;
    }
    println!(
        "total old {:.1} ms new {:.1} ms x{:.2}",
        told * 1e3,
        tnew * 1e3,
        told / tnew
    );
    let _ = mem::PSMCT32;
}
