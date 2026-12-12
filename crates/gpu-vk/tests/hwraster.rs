//! Compute rasterizer vs the software GS renderer (D70). Vulkan tests skip
//! when no device exists, unless `PCPORT_REQUIRE_VULKAN=1`.

use pc_port_gpu_ps2::{reg, Gs};
use pc_port_gpu_vk::hwraster::HwRaster;
use pc_port_gpu_vk::{Gpu, VkError};
use sha2::{Digest, Sha256};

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
fn spirv_is_current() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/shaders/");
    let mut src = std::fs::read(format!("{dir}raster.comp")).unwrap();
    // A CRLF checkout (Windows without .gitattributes) is the same source.
    src.retain(|&b| b != b'\r');
    let want = std::fs::read_to_string(format!("{dir}raster.comp.sha256")).unwrap();
    let got: String = Sha256::digest(&src)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        got,
        want.trim(),
        "raster.comp changed: run scripts/build-shaders.sh"
    );
}

fn xy(x: u64, y: u64) -> u64 {
    (x << 4) | (y << 4) << 16
}

fn rgba(r: u64, g: u64, b: u64, a: u64) -> u64 {
    r | g << 8 | b << 16 | a << 24
}

/// A GS with a scrambled VRAM (so untouched words must stay untouched) and
/// the frame registers set; `frame` is the full FRAME_1 value.
fn gs_with(frame: u64) -> Gs {
    let mut gs = Gs::default();
    let mut n = 0x1234_5678u32;
    for w in gs.vram.iter_mut() {
        n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *w = n;
    }
    gs.write_reg(reg::FRAME_1, frame);
    gs.write_reg(reg::SCISSOR_1, 639 << 16 | 447 << 48);
    gs.write_reg(reg::XYOFFSET_1, 0);
    gs
}

/// Runs `draw` on a software GS, then the recorded calls on the GPU from the
/// pre-draw snapshot, and compares VRAM word for word.
fn compare(frame: u64, draw: impl FnOnce(&mut Gs)) {
    let Some(g) = gpu() else { return };
    let mut gs = gs_with(frame);
    gs.record = Some(vec![]);
    let mut snap = gs.vram.clone();
    let mut clut = gs.clut.clone();
    let before = snap.clone();
    draw(&mut gs);
    let calls = gs.record.take().unwrap();
    assert!(!calls.is_empty());
    let mut hw = HwRaster::new(&g).unwrap();
    let rep = hw.draw(&mut snap, &mut clut, &calls).unwrap();
    assert_eq!(rep.skipped, vec![], "calls skipped");
    assert_eq!(rep.drawn, calls.len());
    assert_ne!(snap, before, "nothing was drawn");
    if let Some(i) = (0..snap.len()).find(|&i| snap[i] != gs.vram[i]) {
        panic!(
            "first difference at word {i:#x}: hw {:#010x} sw {:#010x}",
            snap[i], gs.vram[i]
        );
    }
}

fn sprite(gs: &mut Gs, c: u64, x0: u64, y0: u64, x1: u64, y1: u64) {
    gs.write_reg(reg::PRIM, 6);
    gs.write_reg(reg::RGBAQ, c);
    gs.write_reg(reg::XYZ2, xy(x0, y0));
    gs.write_reg(reg::XYZ2, xy(x1, y1));
}

#[test]
fn flat_sprite_matches_software() {
    compare(10 << 16, |gs| {
        sprite(gs, rgba(0x11, 0x92, 0xC3, 0x74), 13, 21, 77, 45)
    });
}

#[test]
fn gouraud_triangle_matches_software() {
    compare(10 << 16, |gs| {
        gs.write_reg(reg::PRIM, 3 | 1 << 3);
        for (c, x, y) in [
            (rgba(250, 10, 30, 0x40), 20, 18),
            (rgba(15, 240, 60, 0x80), 91, 33),
            (rgba(40, 70, 220, 0xC0), 37, 75),
        ] {
            gs.write_reg(reg::RGBAQ, c);
            gs.write_reg(reg::XYZ2, xy(x, y) | 0x7 | 0x3 << 16);
        }
    });
}

#[test]
fn psmct16_overlapping_sprites_match_software() {
    compare(10 << 16 | 2 << 24, |gs| {
        sprite(gs, rgba(0xF8, 0x40, 0x18, 0x80), 5, 7, 40, 30);
        sprite(gs, rgba(0x20, 0xE8, 0xA0, 0x00), 21, 15, 63, 44);
    });
}

#[test]
fn fbmsk_matches_software() {
    compare(10 << 16 | 0x00F0_0F3C << 32, |gs| {
        sprite(gs, rgba(0xFF, 0x5A, 0xA5, 0xEE), 9, 11, 50, 29);
    });
}

#[test]
fn zero_calls_leave_vram_alone() {
    let Some(g) = gpu() else { return };
    let mut hw = HwRaster::new(&g).unwrap();
    let mut v = vec![7u32; 1 << 20];
    let mut clut = vec![0u32; 512];
    let rep = hw.draw(&mut v, &mut clut, &[]).unwrap();
    assert_eq!(rep.drawn, 0);
    assert!(v.iter().all(|&w| w == 7));
    assert!(matches!(
        hw.draw(&mut v[..10], &mut clut, &[]),
        Err(VkError::Unsupported(_))
    ));
}

/// Two flat triangles sharing a diagonal that passes exactly through pixel
/// centres, plus horizontal/vertical edges on centres: exercises the
/// top-left tie-break rule (in 1/16 pixel units, centres are at integer coordinates here).
#[test]
fn shared_edges_through_pixel_centres_match_software() {
    compare(10 << 16, |gs| {
        let v = |gs: &mut Gs, c: u64, x: u64, y: u64| {
            gs.write_reg(reg::RGBAQ, c);
            gs.write_reg(reg::XYZ2, (x * 16) | (y * 16) << 16);
        };
        gs.write_reg(reg::PRIM, 3);
        v(gs, rgba(200, 30, 60, 0x80), 10, 10);
        v(gs, rgba(200, 30, 60, 0x80), 40, 10);
        v(gs, rgba(200, 30, 60, 0x80), 10, 40);
        gs.write_reg(reg::PRIM, 3);
        v(gs, rgba(20, 190, 90, 0x7F), 40, 10);
        v(gs, rgba(20, 190, 90, 0x7F), 40, 40);
        v(gs, rgba(20, 190, 90, 0x7F), 10, 40);
    });
}
