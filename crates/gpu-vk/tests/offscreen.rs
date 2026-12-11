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
