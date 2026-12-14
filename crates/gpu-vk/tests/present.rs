// SPDX-License-Identifier: GPL-3.0-or-later
//! Presentation options on the GPU (D81): FSR 1 compute shaders vs the CPU
//! oracle, linear blit, aspect rectangles, default = old behaviour. Vulkan
//! tests skip when no device exists, unless `PCPORT_REQUIRE_VULKAN=1`.

use pc_port_gpu_vk::{fsr, target_rect, Aspect, Gpu, PresentOptions, Upscale, VkError};

/// (frame size, target size, aspect) of one differential case.
type Case = ((u32, u32), (u32, u32), Aspect);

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

fn rng(seed: &mut u64) -> u8 {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (*seed >> 56) as u8
}

fn img(w: u32, h: u32, mut f: impl FnMut(u32, u32) -> [u8; 3]) -> Vec<u8> {
    let mut v = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let c = f(x, y);
            v.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    v
}

fn noise(w: u32, h: u32, seed: u64) -> Vec<u8> {
    let mut s = seed;
    img(w, h, |_, _| [rng(&mut s), rng(&mut s), rng(&mut s)])
}

fn gradient(w: u32, h: u32) -> Vec<u8> {
    img(w, h, |x, y| {
        [
            (x * 255 / (w - 1).max(1)) as u8,
            (y * 255 / (h - 1).max(1)) as u8,
            ((x + y) * 255 / (w + h - 2).max(1)) as u8,
        ]
    })
}

fn edges(w: u32, h: u32) -> Vec<u8> {
    img(w, h, |x, y| {
        if (x / 5 + y / 7) % 2 == 0 || 2 * x > y + w / 2 && x > w / 2 {
            [235, 40, 20]
        } else {
            [10, 200, 250]
        }
    })
}

/// The expected target: CPU FSR placed at `target_rect`, black elsewhere.
fn cpu_fsr_target(
    frame: &[u8],
    (w, h): (u32, u32),
    (tw, th): (u32, u32),
    aspect: Aspect,
    sharp: f32,
) -> Vec<u8> {
    let r = target_rect(w, h, tw, th, aspect);
    let up = fsr::fsr(frame, w, h, r.w, r.h, sharp);
    let mut out = vec![0u8; (tw * th * 4) as usize];
    for p in out.chunks_mut(4) {
        p[3] = 255;
    }
    for y in 0..r.h {
        for x in 0..r.w {
            let s = ((y * r.w + x) * 4) as usize;
            let d = (((r.y + y) * tw + r.x + x) * 4) as usize;
            out[d..d + 4].copy_from_slice(&up[s..s + 4]);
        }
    }
    out
}

fn max_diff(a: &[u8], b: &[u8]) -> (u8, usize) {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .enumerate()
        .map(|(i, (x, y))| (x.abs_diff(*y), i))
        .max()
        .unwrap_or((0, 0))
}

/// Largest GPU-vs-CPU difference RCAS can make of a 1-LSB difference in the
/// EASU output (the GPU converts unorm and contracts float operations
/// differently): the centre tap's weight is `1 / (1 + 4 lobe)`, lobe at most
/// `-0.1875 * con`. EASU alone differs by <= 1 (checked with sharpness 30,
/// where RCAS is the identity).
fn tolerance(sharp: f32) -> u8 {
    let con = fsr::rcas_con(sharp);
    (1.0 / (1.0 - 4.0 * 0.1875 * con)).ceil().max(2.0) as u8
}

/// `noise_ok`: random 8-bit noise has exact luma ties between neighbouring
/// texels (r + 2g + b equal), where EASU's direction analysis divides
/// 0 by rounding noise: CPU and GPU may legitimately pick different
/// directions there. A frame of noise therefore only has to agree on all but
/// a tiny fraction of the bytes; every other image must agree everywhere.
#[allow(clippy::too_many_arguments)]
fn check_fsr(
    g: &mut Gpu,
    name: &str,
    frame: &[u8],
    fs: (u32, u32),
    ts: (u32, u32),
    a: Aspect,
    sharp: f32,
    noise_ok: bool,
) {
    let opts = PresentOptions {
        upscale: Upscale::Fsr { sharpness: sharp },
        aspect: a,
    };
    let got = g
        .render_offscreen_with(frame, fs.0, fs.1, ts.0, ts.1, opts)
        .unwrap();
    let want = cpu_fsr_target(frame, fs, ts, a, sharp);
    let tol = tolerance(sharp);
    let (d, i) = max_diff(&got, &want);
    let bad = got
        .iter()
        .zip(&want)
        .filter(|(x, y)| x.abs_diff(**y) > tol)
        .count();
    eprintln!("{name} {fs:?}->{ts:?} sharp {sharp}: max diff {d}, {bad} bytes over {tol}");
    if noise_ok {
        assert!(
            bad * 200 < got.len(),
            "{name} {fs:?}->{ts:?}: {bad} of {} bytes differ by more than {tol}",
            got.len()
        );
    } else {
        assert!(
            d <= tol,
            "{name} {fs:?}->{ts:?}: diff {d} (> {tol}) at byte {i} (px {}, ch {}): gpu {} cpu {}",
            i / 4,
            i % 4,
            got[i],
            want[i]
        );
    }
    let r = target_rect(fs.0, fs.1, ts.0, ts.1, a);
    for y in 0..ts.1 {
        for x in 0..ts.0 {
            let inside = x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h;
            if !inside {
                let o = ((y * ts.0 + x) * 4) as usize;
                assert_eq!(&got[o..o + 4], &[0, 0, 0, 255], "letterbox ({x},{y})");
            }
        }
    }
}

#[test]
fn fsr_matches_cpu_reference() {
    let Some(mut g) = gpu() else { return };
    let cases: [Case; 4] = [
        ((64, 48), (160, 120), Aspect::Square),
        ((320, 224), (640, 480), Aspect::Ratio(4, 3)),
        ((48, 40), (48, 40), Aspect::Square),
        ((37, 29), (101, 77), Aspect::Stretch),
    ];
    for (fs, ts, a) in cases {
        let imgs = [
            ("noise", noise(fs.0, fs.1, 1234)),
            ("gradient", gradient(fs.0, fs.1)),
            ("edges", edges(fs.0, fs.1)),
        ];
        for (name, frame) in &imgs {
            check_fsr(&mut g, name, frame, fs, ts, a, 0.25, *name == "noise");
        }
    }
}

#[test]
fn fsr_sharpness_extremes_and_size_changes() {
    let Some(mut g) = gpu() else { return };
    let (fs, ts) = ((64, 48), (160, 120));
    let frame = edges(64, 48);
    for sharp in [0.0, 2.0] {
        check_fsr(
            &mut g,
            "edges",
            &frame,
            fs,
            ts,
            Aspect::Square,
            sharp,
            false,
        );
    }
    // Rect and frame sizes change between calls on one Gpu (images recreated),
    // and a non-FSR frame in between still works.
    check_fsr(
        &mut g,
        "noise",
        &noise(20, 20, 5),
        (20, 20),
        (90, 50),
        Aspect::Square,
        0.5,
        true,
    );
    let _ = g
        .render_offscreen_with(&frame, 64, 48, 32, 32, PresentOptions::default())
        .unwrap();
    check_fsr(&mut g, "edges", &frame, fs, ts, Aspect::Square, 1.0, false);
}

#[test]
fn linear_blit_interpolates() {
    let Some(mut g) = gpu() else { return };
    let frame = [0, 0, 0, 255, 255, 255, 255, 255];
    let opts = PresentOptions {
        upscale: Upscale::Linear,
        aspect: Aspect::Stretch,
    };
    let out = g.render_offscreen_with(&frame, 2, 1, 8, 1, opts).unwrap();
    // Destination pixel x samples u = (x + 0.5) / 4 texel-edge units; with
    // texel centres at 0.5 and 1.5 the weight of white is clamp(u*2 - ... ):
    // t = clamp((x + 0.5) / 4 - 0.5, 0, 1) → 0, 0, .125, .375, .625, .875, 1, 1.
    let want = [0.0, 0.0, 0.125, 0.375, 0.625, 0.875, 1.0, 1.0].map(|t: f32| (t * 255.0).round());
    for (x, w) in want.iter().enumerate() {
        for c in 0..3 {
            let v = out[x * 4 + c] as f32;
            assert!((v - w).abs() <= 1.0, "x {x} ch {c}: {v} vs {w}");
        }
        assert_eq!(out[x * 4 + 3], 255);
    }
    // Nearest of the same frame stays a hard step.
    let n = g
        .render_offscreen_with(
            &frame,
            2,
            1,
            8,
            1,
            PresentOptions {
                upscale: Upscale::Nearest,
                aspect: Aspect::Stretch,
            },
        )
        .unwrap();
    assert!(n.chunks(4).take(4).all(|p| p[0] == 0));
    assert!(n.chunks(4).skip(4).all(|p| p[0] == 255));
}

#[test]
fn aspect_places_the_frame_at_target_rect() {
    let Some(mut g) = gpu() else { return };
    // Four distinct corner colours, nearest scaling keeps them at the rect corners.
    let frame = img(4, 4, |x, y| match (x < 2, y < 2) {
        (true, true) => [255, 0, 0],
        (false, true) => [0, 255, 0],
        (true, false) => [0, 0, 255],
        (false, false) => [255, 255, 0],
    });
    let (tw, th) = (64u32, 24u32);
    for a in [Aspect::Ratio(4, 3), Aspect::Stretch, Aspect::Square] {
        let opts = PresentOptions {
            upscale: Upscale::Nearest,
            aspect: a,
        };
        let out = g.render_offscreen_with(&frame, 4, 4, tw, th, opts).unwrap();
        let r = target_rect(4, 4, tw, th, a);
        assert!(r.w > 0 && r.h > 0);
        let px = |x: u32, y: u32| {
            let o = ((y * tw + x) * 4) as usize;
            [out[o], out[o + 1], out[o + 2], out[o + 3]]
        };
        for y in 0..th {
            for x in 0..tw {
                let inside = x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h;
                if !inside {
                    assert_eq!(px(x, y), [0, 0, 0, 255], "{a:?} outside ({x},{y})");
                }
            }
        }
        assert_eq!(px(r.x, r.y), [255, 0, 0, 255], "{a:?} top-left");
        assert_eq!(px(r.x + r.w - 1, r.y), [0, 255, 0, 255], "{a:?} top-right");
        assert_eq!(
            px(r.x, r.y + r.h - 1),
            [0, 0, 255, 255],
            "{a:?} bottom-left"
        );
        assert_eq!(
            px(r.x + r.w - 1, r.y + r.h - 1),
            [255, 255, 0, 255],
            "{a:?} bottom-right"
        );
    }
    // Ratio(4,3) in 64x24 is 32x24 centred; Stretch fills everything.
    assert_eq!(
        target_rect(4, 4, 64, 24, Aspect::Ratio(4, 3)),
        pc_port_gpu_vk::Rect {
            x: 16,
            y: 0,
            w: 32,
            h: 24
        }
    );
}

#[test]
fn default_options_equal_old_render_offscreen() {
    let Some(mut g) = gpu() else { return };
    let frame = noise(40, 30, 77);
    for (tw, th) in [(100, 60), (40, 30), (33, 90)] {
        let a = g.render_offscreen(&frame, 40, 30, tw, th).unwrap();
        let b = g
            .render_offscreen_with(&frame, 40, 30, tw, th, PresentOptions::default())
            .unwrap();
        assert_eq!(a, b);
    }
}
