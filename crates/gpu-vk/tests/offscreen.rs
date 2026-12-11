//! Offscreen rendering through the same commands as the window path (D68).
//! Skipped when no Vulkan device exists, unless `PCPORT_REQUIRE_VULKAN=1`.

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

#[test]
fn identity_blit_round_trips_every_byte() {
    let Some(mut g) = gpu() else { return };
    let (w, h) = (7u32, 5u32);
    let rgba: Vec<u8> = (0..w * h * 4).map(|i| (i * 37 % 251) as u8).collect();
    let out = g.render_offscreen(&rgba, w, h, w, h).unwrap();
    assert_eq!(out, rgba);
}

const BLACK: [u8; 4] = [0, 0, 0, 255];

/// Deterministic, non-repeating-looking RGBA pattern with distinct neighbours.
fn pattern(w: u32, h: u32, seed: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let n = x
                .wrapping_mul(2_654_435_761)
                .wrapping_add(y.wrapping_mul(40_503))
                .wrapping_add(seed.wrapping_mul(97));
            v.extend_from_slice(&[
                (n >> 3) as u8,
                (n >> 11) as u8,
                (n >> 19) as u8,
                (n >> 24) as u8,
            ]);
        }
    }
    v
}

fn pixel(buf: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let o = ((y * w + x) * 4) as usize;
    [buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]
}

/// Plain-loop k-times integer expansion.
fn scale_k(src: &[u8], w: u32, h: u32, k: u32) -> Vec<u8> {
    let mut out = Vec::new();
    for y in 0..h * k {
        for x in 0..w * k {
            out.extend_from_slice(&pixel(src, w, x / k, y / k));
        }
    }
    out
}

#[test]
fn identity_round_trip_various_sizes() {
    let Some(mut g) = gpu() else { return };
    for (w, h) in [(1, 1), (3, 7), (640, 448), (4096, 1)] {
        let rgba = pattern(w, h, w);
        let out = g.render_offscreen(&rgba, w, h, w, h).unwrap();
        assert_eq!(out.len(), rgba.len(), "{w}x{h}");
        assert!(out == rgba, "{w}x{h} differs");
    }
}

#[test]
fn integer_scale_makes_exact_blocks() {
    let Some(mut g) = gpu() else { return };
    for (w, h) in [(1, 1), (3, 2), (5, 7)] {
        let rgba = pattern(w, h, 5);
        for k in [2, 3] {
            let out = g.render_offscreen(&rgba, w, h, w * k, h * k).unwrap();
            assert!(out == scale_k(&rgba, w, h, k), "{w}x{h} x{k}");
        }
    }
}

#[test]
fn letterbox_rows_are_black() {
    let Some(mut g) = gpu() else { return };
    // 4x2 into 4x4: width-bound, scaled rect is 4x2 at x=0, y=(4-2)/2=1.
    // Rows 0 and 3 black, rows 1..=2 are source rows 0..=1.
    let src = pattern(4, 2, 1);
    let out = g.render_offscreen(&src, 4, 2, 4, 4).unwrap();
    assert_eq!(out.len(), 4 * 4 * 4);
    for x in 0..4 {
        assert_eq!(pixel(&out, 4, x, 0), BLACK);
        assert_eq!(pixel(&out, 4, x, 3), BLACK);
        assert_eq!(pixel(&out, 4, x, 1), pixel(&src, 4, x, 0));
        assert_eq!(pixel(&out, 4, x, 2), pixel(&src, 4, x, 1));
    }
}

#[test]
fn pillarbox_columns_are_black() {
    let Some(mut g) = gpu() else { return };
    // 2x4 into 8x4: height-bound, scaled rect is 2x4 at x=(8-2)/2=3, y=0.
    // Columns 0..=2 and 5..=7 black; columns 3..=4 are source columns 0..=1.
    let src = pattern(2, 4, 2);
    let out = g.render_offscreen(&src, 2, 4, 8, 4).unwrap();
    for y in 0..4 {
        for x in 0..8 {
            let want = if (3..=4).contains(&x) {
                pixel(&src, 2, x - 3, y)
            } else {
                BLACK
            };
            assert_eq!(pixel(&out, 8, x, y), want, "({x},{y})");
        }
    }
}

#[test]
fn letterbox_with_scaling() {
    let Some(mut g) = gpu() else { return };
    // 2x2 into 8x4: height-bound, rect 4x4 at x=(8-4)/2=2; each source pixel
    // becomes a 2x2 block; columns 0..=1 and 6..=7 black.
    let src = pattern(2, 2, 3);
    let out = g.render_offscreen(&src, 2, 2, 8, 4).unwrap();
    for y in 0..4 {
        for x in 0..8 {
            let want = if (2..6).contains(&x) {
                pixel(&src, 2, (x - 2) / 2, y / 2)
            } else {
                BLACK
            };
            assert_eq!(pixel(&out, 8, x, y), want, "({x},{y})");
        }
    }
}

#[test]
fn size_changes_and_repeats_stay_correct() {
    let Some(mut g) = gpu() else { return };
    let a = pattern(8, 8, 1);
    let b = pattern(3, 5, 2);
    for round in 0..3 {
        assert!(
            g.render_offscreen(&a, 8, 8, 8, 8).unwrap() == a,
            "a round {round}"
        );
        assert!(
            g.render_offscreen(&b, 3, 5, 3, 5).unwrap() == b,
            "b round {round}"
        );
    }
    for i in 0..10 {
        let f = pattern(8, 8, 100 + i);
        assert!(
            g.render_offscreen(&f, 8, 8, 8, 8).unwrap() == f,
            "repeat {i}"
        );
    }
    // Target size changes with the same source.
    assert!(g.render_offscreen(&b, 3, 5, 6, 10).unwrap() == scale_k(&b, 3, 5, 2));
    assert!(g.render_offscreen(&b, 3, 5, 3, 5).unwrap() == b);
}

#[test]
fn bad_input_is_rejected_and_gpu_survives() {
    let Some(mut g) = gpu() else { return };
    let ok = pattern(4, 4, 9);
    let big = vec![0u8; 4097 * 4];
    let cases: Vec<(&[u8], u32, u32, u32, u32)> = vec![
        (&ok[..ok.len() - 1], 4, 4, 4, 4), // short
        (&ok, 4, 3, 4, 4),                 // wrong length for size
        (&[], 0, 0, 4, 4),                 // zero size
        (&ok, 0, 4, 4, 4),
        (&ok, 4, 4, 0, 4), // zero target
        (&ok, 4, 4, 4, 0),
        (&big, 4097, 1, 4, 4), // > MAX_DIM
        (&big, 1, 4097, 4, 4),
    ];
    for (i, (d, w, h, ow, oh)) in cases.into_iter().enumerate() {
        match g.render_offscreen(d, w, h, ow, oh) {
            Err(VkError::BadFrame(_)) => {}
            other => panic!("case {i}: expected BadFrame, got {other:?}"),
        }
        assert!(
            g.render_offscreen(&ok, 4, 4, 4, 4).unwrap() == ok,
            "after case {i}"
        );
    }
}

#[test]
fn real_gs_frame_identity_and_2x() {
    use pc_port_gpu_ps2::{reg, Gs};
    let Some(mut g) = gpu() else { return };
    let q = |lo: u64, hi: u64| {
        let mut b = [0u8; 16];
        b[..8].copy_from_slice(&lo.to_le_bytes());
        b[8..].copy_from_slice(&hi.to_le_bytes());
        b
    };
    let mut gs = Gs::default();
    let writes = [
        (reg::FRAME_1, 10u64 << 16),
        (reg::SCISSOR_1, 639 << 16 | 447 << 48),
        (reg::XYOFFSET_1, 0),
        (reg::PRIM, 6),
        (reg::RGBAQ, 0x8000_00FF),
        (reg::XYZ2, (10u64 << 4) | (20u64 << 4) << 16),
        (reg::XYZ2, (300u64 << 4) | (200u64 << 4) << 16),
    ];
    gs.gif_qword(&q(writes.len() as u64 | 1 << 15 | 1 << 60, 0xE));
    for &(r, d) in &writes {
        gs.gif_qword(&q(d, r as u64));
    }
    let dispfb = 10 << 9;
    let display = 3 << 23 | 2559u64 << 32 | 447u64 << 44;
    let f = gs.snapshot(1, [dispfb, 0], [display, 0]).unwrap();
    assert_eq!((f.width, f.height), (640, 448));
    // The sprite is really there (red at (10,20)), so this is not an empty frame.
    assert_eq!(pixel(&f.rgba, f.width, 10, 20)[0], 0xFF);
    let out = g
        .render_offscreen(&f.rgba, f.width, f.height, f.width, f.height)
        .unwrap();
    assert!(out == f.rgba, "identity");
    let out2 = g
        .render_offscreen(&f.rgba, f.width, f.height, f.width * 2, f.height * 2)
        .unwrap();
    assert!(out2 == scale_k(&f.rgba, f.width, f.height, 2), "2x");
}
