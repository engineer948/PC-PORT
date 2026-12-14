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
    let mut checked = 0;
    for ent in std::fs::read_dir(dir).unwrap() {
        let path = ent.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("comp") {
            continue;
        }
        let name = path.file_name().unwrap().to_str().unwrap().to_string();
        let mut src = std::fs::read(&path).unwrap();
        // A CRLF checkout (Windows without .gitattributes) is the same source.
        src.retain(|&b| b != b'\r');
        let want = std::fs::read_to_string(format!("{dir}{name}.sha256")).unwrap();
        let got: String = Sha256::digest(&src)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            got,
            want.trim(),
            "{name} changed: run scripts/build-shaders.sh"
        );
        assert!(
            std::fs::metadata(format!("{dir}{name}.spv")).unwrap().len() > 0,
            "{name}.spv missing"
        );
        checked += 1;
    }
    assert!(checked >= 3, "only {checked} shaders found");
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

// ---------------------------------------------------------------------------
// Known values worked out by hand (no software-renderer oracle, D72). The ops
// are recorded through `Gs` only as a convenient way to build the stream; the
// expected pixels are plain integers computed in the comments.

use pc_port_gpu_ps2::{mem, DrawCall, GsOp, Vertex};

fn put(vram: &mut [u32], psm: u8, base: u32, bw: u32, x: u32, y: u32, v: u32) {
    mem::write(vram, mem::locate(psm, base, bw, x, y).unwrap(), v, 0);
}

/// Reads the raw value of pixel (x, y) in a buffer of format `psm`.
fn get(vram: &[u32], psm: u8, base: u32, bw: u32, x: u32, y: u32) -> u32 {
    mem::read(vram, mem::locate(psm, base, bw, x, y).unwrap())
}

/// Frame pixel of the 640-wide PSMCT32 frame at FBP 0.
fn fpx(vram: &[u32], x: u32, y: u32) -> u32 {
    get(vram, mem::PSMCT32, 0, 10, x, y)
}

fn word(r: u32, g: u32, b: u32, a: u32) -> u32 {
    r | g << 8 | b << 16 | a << 24
}

/// Runs `draw` on a zeroed `Gs` (after `setup` prepared VRAM directly) to
/// record the ops, then replays them on the GPU from the pre-draw VRAM and
/// returns the GPU's VRAM (None without a device).
fn scene(frame: u64, setup: impl FnOnce(&mut Gs), draw: impl FnOnce(&mut Gs)) -> Option<Vec<u32>> {
    let g = gpu()?;
    let mut gs = Gs::default();
    gs.write_reg(reg::FRAME_1, frame);
    gs.write_reg(reg::SCISSOR_1, 639 << 16 | 447 << 48);
    gs.write_reg(reg::XYOFFSET_1, 0);
    setup(&mut gs);
    gs.record = Some(vec![]);
    let mut vram = gs.vram.clone();
    let mut clut = gs.clut.clone();
    draw(&mut gs);
    let ops = gs.record.take().unwrap();
    let mut hw = HwRaster::new(&g).unwrap();
    let rep = hw.draw(&mut vram, &mut clut, &ops).unwrap();
    assert_eq!(rep.skipped, vec![], "calls skipped");
    Some(vram)
}

fn xyz(x: u64, y: u64, z: u64) -> u64 {
    xy(x, y) | z << 32
}

/// Flat sprite with both vertices at depth `z`.
fn zsprite(gs: &mut Gs, c: u64, x0: u64, y0: u64, x1: u64, y1: u64, z: u64) {
    gs.write_reg(reg::PRIM, 6);
    gs.write_reg(reg::RGBAQ, c);
    gs.write_reg(reg::XYZ2, xyz(x0, y0, z));
    gs.write_reg(reg::XYZ2, xyz(x1, y1, z));
}

#[test]
fn blend_uses_an_arithmetic_shift() {
    // ALPHA: A = source (0), B = dest (1), C = FIX (2), D = dest (1), FIX 0x40.
    // result = ((Cs - Cd) * 0x40 >> 7) + Cd per channel, alpha = source alpha.
    let alpha = 1 << 2 | 2 << 4 | 1 << 6 | 0x40 << 32;
    let dst = word(0x50, 0xC0, 0x08, 0x33);
    let Some(v) = scene(
        10 << 16,
        |gs| {
            for y in 0..16 {
                for x in 0..16 {
                    put(&mut gs.vram, 0, 0, 10, x, y, dst);
                }
            }
        },
        |gs| {
            gs.write_reg(reg::ALPHA_1, alpha);
            gs.write_reg(reg::PRIM, 6 | 1 << 6); // sprite, ABE
            gs.write_reg(reg::RGBAQ, rgba(0x11, 0x00, 0xFF, 0x80));
            gs.write_reg(reg::XYZ2, xy(4, 4));
            gs.write_reg(reg::XYZ2, xy(12, 12));
        },
    ) else {
        return;
    };
    // R: (0x11 - 0x50) = 17 - 80 = -63; -63 * 64 = -4032; >> 7 arithmetic =
    //    floor(-31.5) = -32 (a truncating shift would give -31); + 80 = 48 = 0x30.
    // G: (0 - 192) = -192; * 64 = -12288; >> 7 = -96; + 192 = 96 = 0x60.
    // B: (255 - 8) = 247; * 64 = 15808; >> 7 = 123 (123.5 floored); + 8 = 131 = 0x83.
    // A: the source alpha 0x80.
    let want = word(0x30, 0x60, 0x83, 0x80);
    assert_eq!(fpx(&v, 4, 4), want, "{:#x}", fpx(&v, 4, 4));
    assert_eq!(fpx(&v, 11, 11), want);
    assert_eq!(fpx(&v, 7, 9), want);
    // Outside the sprite (half-open: x, y = 12 excluded) the dest is intact.
    assert_eq!(fpx(&v, 12, 11), dst);
    assert_eq!(fpx(&v, 11, 12), dst);
    assert_eq!(fpx(&v, 3, 3), dst);
}

#[test]
fn ct16_destination_alpha_bit_means_0x80() {
    // PSMCT16 frame. ALPHA: A = src, B = dst, C = dest alpha (1), D = dst:
    // result = ((Cs - Cd) * Ad >> 7) + Cd. Ad = 0x80 if the pixel's A bit is
    // set, else 0.
    let alpha = 1 << 2 | 1 << 4 | 1 << 6;
    let Some(v) = scene(
        10 << 16 | 2 << 24,
        |gs| {
            // (0,0): A=1, r5 = 0x1F (colour 0xF8,0,0). (1,0): A=0, same colour.
            put(&mut gs.vram, mem::PSMCT16, 0, 10, 0, 0, 0x8000 | 0x1F);
            put(&mut gs.vram, mem::PSMCT16, 0, 10, 1, 0, 0x1F);
        },
        |gs| {
            gs.write_reg(reg::ALPHA_1, alpha);
            gs.write_reg(reg::PRIM, 6 | 1 << 6);
            gs.write_reg(reg::RGBAQ, rgba(0x40, 0x80, 0xC0, 0x99));
            gs.write_reg(reg::XYZ2, xy(0, 0));
            gs.write_reg(reg::XYZ2, xy(2, 1));
        },
    ) else {
        return;
    };
    let p = |x| get(&v, mem::PSMCT16, 0, 10, x, 0);
    // (0,0): Ad = 0x80, factor 0x80 >> 7 = 1: result = Cs - Cd + Cd = Cs =
    // (0x40, 0x80, 0xC0). Packed 5:5:5 = r 0x40>>3 = 8, g 0x80>>3 = 16,
    // b 0xC0>>3 = 24; A bit from the source alpha 0x99 >= 0x80 = 1:
    // 1<<15 | 24<<10 | 16<<5 | 8 = 0x8000 + 0x6000 + 0x200 + 8 = 0xE208.
    assert_eq!(p(0), 0xE208, "{:#x}", p(0));
    // (1,0): Ad = 0: result = Cd = (0xF8, 0, 0) -> r5 = 0x1F; A bit = 1
    // (source alpha): 0x8000 | 0x1F = 0x801F.
    assert_eq!(p(1), 0x801F, "{:#x}", p(1));
}

const ZBP: u64 = 200; // 200 * 2048 words, past the 640x448 frame (140 pages)
const ZBASE: u32 = 200 * 2048;

fn zrd(v: &[u32], psm: u8, x: u32, y: u32) -> u32 {
    get(v, psm, ZBASE, 10, x, y)
}

/// TEST_1 with ZTE and the given ZTST.
fn ztest(zst: u64) -> u64 {
    1 << 16 | zst << 17
}

#[test]
fn depth_ge_hides_the_lower_sprite_and_keeps_z() {
    let Some(v) = scene(
        10 << 16,
        |_| {},
        |gs| {
            gs.write_reg(reg::ZBUF_1, ZBP); // Z32, written
            gs.write_reg(reg::TEST_1, ztest(2)); // ZTST >=
            zsprite(gs, rgba(0x11, 0x22, 0x33, 0x44), 0, 0, 8, 8, 100);
            // z 50 >= 100 is false: hidden.
            zsprite(gs, rgba(0xAA, 0xBB, 0xCC, 0xDD), 0, 0, 8, 8, 50);
        },
    ) else {
        return;
    };
    // Z buffer starts at 0: first sprite 100 >= 0 passes and writes 100.
    for (x, y) in [(0, 0), (7, 7), (3, 5)] {
        assert_eq!(fpx(&v, x, y), word(0x11, 0x22, 0x33, 0x44));
        assert_eq!(zrd(&v, mem::PSMZ32, x, y), 100);
    }
    assert_eq!(fpx(&v, 8, 0), 0);
    assert_eq!(zrd(&v, mem::PSMZ32, 8, 0), 0);
}

#[test]
fn depth_gt_rejects_equal_z_and_accepts_greater() {
    let run = |z2: u64| {
        scene(
            10 << 16,
            |_| {},
            |gs| {
                gs.write_reg(reg::ZBUF_1, ZBP);
                // First sprite with ZTST always (1) to put 100 in the buffer.
                gs.write_reg(reg::TEST_1, ztest(1));
                zsprite(gs, rgba(1, 2, 3, 4), 0, 0, 8, 8, 100);
                gs.write_reg(reg::TEST_1, ztest(3)); // ZTST >
                zsprite(gs, rgba(0x55, 0x66, 0x77, 0x88), 0, 0, 8, 8, z2);
            },
        )
    };
    let Some(v) = run(100) else { return };
    // 100 > 100 is false: first colour and Z stay.
    assert_eq!(fpx(&v, 2, 2), word(1, 2, 3, 4));
    assert_eq!(zrd(&v, mem::PSMZ32, 2, 2), 100);
    let v = run(101).unwrap();
    assert_eq!(fpx(&v, 2, 2), word(0x55, 0x66, 0x77, 0x88));
    assert_eq!(zrd(&v, mem::PSMZ32, 2, 2), 101);
}

#[test]
fn z_is_clamped_to_the_format_maximum() {
    // Z24 (ZBUF PSM field 1): 0x01FFFFFF -> 0xFFFFFF.
    let Some(v) = scene(
        10 << 16,
        |_| {},
        |gs| {
            gs.write_reg(reg::ZBUF_1, ZBP | 1 << 24);
            gs.write_reg(reg::TEST_1, ztest(1));
            zsprite(gs, rgba(9, 9, 9, 9), 0, 0, 4, 4, 0x01FF_FFFF);
        },
    ) else {
        return;
    };
    assert_eq!(zrd(&v, mem::PSMZ24, 1, 1), 0xFF_FFFF);
    assert_eq!(fpx(&v, 1, 1), word(9, 9, 9, 9));
    // Z16 (field 2): 0x00012345 -> 0xFFFF.
    let v = scene(
        10 << 16,
        |_| {},
        |gs| {
            gs.write_reg(reg::ZBUF_1, ZBP | 2 << 24);
            gs.write_reg(reg::TEST_1, ztest(1));
            zsprite(gs, rgba(9, 9, 9, 9), 0, 0, 4, 4, 0x0001_2345);
        },
    )
    .unwrap();
    assert_eq!(zrd(&v, mem::PSMZ16, 1, 1), 0xFFFF);
}

#[test]
fn zmsk_leaves_z_untouched() {
    let Some(v) = scene(
        10 << 16,
        |gs| put(&mut gs.vram, mem::PSMZ32, ZBASE, 10, 1, 1, 0x1234),
        |gs| {
            gs.write_reg(reg::ZBUF_1, ZBP | 1 << 32); // ZMSK
            gs.write_reg(reg::TEST_1, ztest(1)); // always passes
            zsprite(gs, rgba(7, 8, 9, 10), 0, 0, 4, 4, 500);
        },
    ) else {
        return;
    };
    assert_eq!(fpx(&v, 1, 1), word(7, 8, 9, 10), "colour is still drawn");
    assert_eq!(zrd(&v, mem::PSMZ32, 1, 1), 0x1234);
    assert_eq!(zrd(&v, mem::PSMZ32, 2, 2), 0);
}

#[test]
fn alpha_test_afail_modes() {
    let dst = word(1, 2, 3, 0x77);
    let src = rgba(0xAA, 0xBB, 0xCC, 0x10);
    let strip = |gs: &mut Gs, test: u64, x0: u64| {
        gs.write_reg(reg::TEST_1, test);
        gs.write_reg(reg::PRIM, 6);
        gs.write_reg(reg::RGBAQ, src);
        gs.write_reg(reg::XYZ2, xy(x0, 0));
        gs.write_reg(reg::XYZ2, xy(x0 + 4, 2));
    };
    let Some(v) = scene(
        10 << 16,
        |gs| {
            for y in 0..2 {
                for x in 0..16 {
                    put(&mut gs.vram, 0, 0, 10, x, y, dst);
                }
            }
        },
        |gs| {
            // ATE | ATST never (0) | AFAIL 3 = RGB only.
            strip(gs, 1 | 3 << 12, 0);
            // AFAIL 0 = keep nothing (pixel unchanged).
            strip(gs, 1, 4);
            // ATST < (2), AREF 0x20: alpha 0x10 < 0x20 passes -> full write.
            strip(gs, 1 | 2 << 1 | 0x20 << 4, 8);
            // ATST < , AREF 0x08: 0x10 < 0x08 fails; AFAIL 1 = frame only: full write.
            strip(gs, 1 | 2 << 1 | 0x08 << 4 | 1 << 12, 12);
        },
    ) else {
        return;
    };
    assert_eq!(
        fpx(&v, 1, 1),
        word(0xAA, 0xBB, 0xCC, 0x77),
        "RGB only keeps alpha"
    );
    assert_eq!(fpx(&v, 5, 1), dst, "AFAIL 0 writes nothing");
    assert_eq!(fpx(&v, 9, 1), word(0xAA, 0xBB, 0xCC, 0x10), "passed");
    assert_eq!(
        fpx(&v, 13, 1),
        word(0xAA, 0xBB, 0xCC, 0x10),
        "AFAIL 1 writes frame"
    );
}

const TEX_BASE: u32 = 4096 * 64;
const CLUT_BASE: u32 = 5120 * 64;

/// Colour of CLUT entry e (A = 0x80).
fn ce(e: u32) -> u32 {
    word(e * 16, e * 4 + 2, e * 8 + 1, 0x80)
}

const IDX: [u32; 8] = [3, 1, 0, 2, 15, 7, 3, 1];

/// TEX0: PSMT4 at TBP0 4096, TBW 2, 8x2 texels, TCC, decal, CLUT at CBP
/// 5120 (CT32, CSA 0), CLD 1.
fn t4_tex0() -> u64 {
    4096 | 2 << 14 | 0x14 << 20 | 3 << 26 | 1 << 30 | 1 << 34 | 1 << 35 | 5120 << 37 | 1 << 61
}

fn prep_t4(vram: &mut [u32]) {
    for (x, &i) in IDX.iter().enumerate() {
        put(vram, mem::PSMT4, TEX_BASE, 2, x as u32, 0, i);
    }
    for e in 0..16 {
        put(vram, mem::PSMCT32, CLUT_BASE, 1, e % 8, e / 8, ce(e));
    }
}

fn uv(u: u64, v: u64) -> u64 {
    (u << 4) | (v << 4) << 16
}

fn tex_sprite(gs: &mut Gs, y: u64) {
    gs.write_reg(reg::PRIM, 6 | 1 << 4 | 1 << 8); // TME, FST
    gs.write_reg(reg::UV, uv(0, 0));
    gs.write_reg(reg::XYZ2, xy(0, y));
    gs.write_reg(reg::UV, uv(8, 1));
    gs.write_reg(reg::XYZ2, xy(8, y + 1));
}

#[test]
fn t4_texture_through_the_clut_by_hand() {
    // Hand-made op list: Clut load, then a draw. No Gs involved at all.
    let Some(g) = gpu() else { return };
    let mut vram = vec![0u32; 1 << 20];
    prep_t4(&mut vram);
    let mut clut = vec![0u32; 512];
    let tex0 = t4_tex0();
    let call = DrawCall {
        prim: 6,
        attrs: 1 << 4 | 1 << 8,
        verts: [
            Vertex {
                x: 0,
                y: 0,
                u: 0,
                v: 0,
                ..Vertex::default()
            },
            Vertex {
                x: 8 * 16,
                y: 16,
                u: 8 * 16,
                v: 16,
                ..Vertex::default()
            },
            Vertex::default(),
        ],
        frame: 10 << 16,
        scissor: 639 << 16 | 447 << 48,
        tex0,
        tex1: 0,
        clamp: 0,
        alpha: 0,
        test: 0,
        zbuf: 0,
        texa: 0,
    };
    let mut hw = HwRaster::new(&g).unwrap();
    let ops = [GsOp::Clut { tex0 }, GsOp::Draw(call)];
    let rep = hw.draw(&mut vram, &mut clut, &ops).unwrap();
    assert_eq!((rep.drawn, rep.skipped_count), (1, 0));
    // Entry e = (e*16, e*4+2, e*8+1, 0x80): idx 3 = (48, 14, 25), idx 1 =
    // (16, 6, 9), idx 0 = (0, 2, 1), idx 2 = (32, 10, 17), idx 15 = (240,
    // 62, 121), idx 7 = (112, 30, 57).
    let want = [
        word(48, 14, 25, 0x80),
        word(16, 6, 9, 0x80),
        word(0, 2, 1, 0x80),
        word(32, 10, 17, 0x80),
        word(240, 62, 121, 0x80),
        word(112, 30, 57, 0x80),
        word(48, 14, 25, 0x80),
        word(16, 6, 9, 0x80),
    ];
    for (x, &w) in want.iter().enumerate() {
        assert_eq!(
            fpx(&vram, x as u32, 0),
            w,
            "x={x} {:#x}",
            fpx(&vram, x as u32, 0)
        );
    }
    assert_eq!(fpx(&vram, 8, 0), 0);
    assert_eq!(fpx(&vram, 0, 1), 0);
    // The CLUT buffer got the 16 entries too (the CLUT load went through xfer).
    assert_eq!(clut[3], ce(3));
}

#[test]
fn clut_snapshots_and_image_ops_between_draws() {
    // Draw 1 loads the CLUT; an upload then overwrites CLUT entries 0..3 in
    // VRAM; draw 2 must still use the loaded CLUT (the GS reads its CLUT
    // buffer, not VRAM); a new TEX0 write reloads it for draw 3.
    let new = [
        word(0xF0, 0x55, 0xAA, 0x80),
        word(0xE0, 0x55, 0xAB, 0x80),
        word(0xD0, 0x55, 0xAC, 0x80),
        word(0xC0, 0x55, 0xAD, 0x80),
    ];
    let Some(v) = scene(10 << 16, prep_t4_gs, |gs| {
        gs.write_reg(reg::TEX0_1, t4_tex0());
        tex_sprite(gs, 0);
        // Upload 4 CT32 pixels to the CLUT area.
        gs.write_reg(reg::BITBLTBUF, 5120 << 32 | 1 << 48);
        gs.write_reg(reg::TRXPOS, 0);
        gs.write_reg(reg::TRXREG, 4 | 1 << 32);
        gs.write_reg(reg::TRXDIR, 0);
        let mut qw = [0u8; 16];
        for (i, n) in new.iter().enumerate() {
            qw[4 * i..4 * i + 4].copy_from_slice(&n.to_le_bytes());
        }
        gs.image_qword(&qw);
        tex_sprite(gs, 2);
        gs.write_reg(reg::TEX0_1, t4_tex0()); // CLD 1 again
        tex_sprite(gs, 4);
    }) else {
        return;
    };
    // The upload itself landed in VRAM.
    assert_eq!(get(&v, mem::PSMCT32, CLUT_BASE, 1, 2, 0), new[2]);
    for (x, &i) in IDX.iter().enumerate() {
        let x = x as u32;
        let old = ce(i);
        // Row 2 (old CLUT) = ce(i); row 4: entries 0..3 replaced by `new`.
        assert_eq!(fpx(&v, x, 0), old, "draw 1 x={x}");
        assert_eq!(fpx(&v, x, 2), old, "draw 2 x={x} must use the snapshot");
        let want = if i < 4 { new[i as usize] } else { old };
        assert_eq!(fpx(&v, x, 4), want, "draw 3 x={x}");
    }
}

fn prep_t4_gs(gs: &mut Gs) {
    prep_t4(&mut gs.vram);
}

#[test]
fn an_image_op_between_two_draws_changes_the_texture_of_the_second() {
    // CT32 texture 4x1 at TBP0 4096, initially zero.
    let tex0 = 4096 | 1 << 14 | 2 << 26 | 1 << 34 | 1 << 35; // TBW 1, TW 4, TCC, decal
    let cols = [
        word(1, 2, 3, 0x81),
        word(10, 20, 30, 0x82),
        word(100, 110, 120, 0x83),
        word(200, 210, 220, 0x84),
    ];
    let Some(v) = scene(
        10 << 16,
        |gs| {
            for x in 0..8 {
                put(&mut gs.vram, 0, 0, 10, x, 0, 0xDEAD_BEEF);
                put(&mut gs.vram, 0, 0, 10, x, 2, 0xDEAD_BEEF);
            }
        },
        |gs| {
            gs.write_reg(reg::TEX0_1, tex0);
            let draw = |gs: &mut Gs, y: u64| {
                gs.write_reg(reg::PRIM, 6 | 1 << 4 | 1 << 8);
                gs.write_reg(reg::UV, uv(0, 0));
                gs.write_reg(reg::XYZ2, xy(0, y));
                gs.write_reg(reg::UV, uv(4, 1));
                gs.write_reg(reg::XYZ2, xy(4, y + 1));
            };
            draw(gs, 0);
            gs.write_reg(reg::BITBLTBUF, 4096 << 32 | 1 << 48);
            gs.write_reg(reg::TRXPOS, 0);
            gs.write_reg(reg::TRXREG, 4 | 1 << 32);
            gs.write_reg(reg::TRXDIR, 0);
            let mut qw = [0u8; 16];
            for (i, n) in cols.iter().enumerate() {
                qw[4 * i..4 * i + 4].copy_from_slice(&n.to_le_bytes());
            }
            gs.image_qword(&qw);
            draw(gs, 2);
        },
    ) else {
        return;
    };
    for x in 0..4u32 {
        // Decal + TCC: pixel = texel (rgb and alpha). First draw: texture all zero.
        assert_eq!(fpx(&v, x, 0), 0, "draw 1 x={x}");
        assert_eq!(fpx(&v, x, 2), cols[x as usize], "draw 2 x={x}");
    }
    assert_eq!(fpx(&v, 4, 0), 0xDEAD_BEEF);
    assert_eq!(fpx(&v, 4, 2), 0xDEAD_BEEF);
}
