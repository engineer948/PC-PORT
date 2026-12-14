// SPDX-License-Identifier: GPL-3.0-or-later
//! The Vulkan GS renderer in runs (D82, SCHEDULE 17b).
//!
//! The software `Gs` runs in hardware replay mode (`Gs::set_hw_replay`): it
//! records every op of a run chunk but rasterizes nothing. At the end of the
//! chunk [`HwGs::flush`] replays the ops with [`HwRaster::draw`] on top of a
//! copy of the VRAM/CLUT **the chunk started from** (transfers and CLUT loads
//! are replayed in order with the draws, so the GS's own already-updated
//! VRAM must not be the base), then writes the result back into the `Gs`.
//! Afterwards the base equals the `Gs` again, ready for the next chunk.
//!
//! The rasterizer runs on its own headless device (`Gpu::headless`), separate
//! from the window's presenter, so the two never borrow each other.

use crate::hwraster::{HwRaster, CLUT_WORDS};
use crate::{Gpu, Result, VkError};
use pc_port_gpu_ps2::mem::VRAM_WORDS;
use pc_port_gpu_ps2::Gs;

/// Totals over all flushes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HwGsStats {
    pub flushes: u64,
    /// Primitives drawn on the GPU.
    pub drawn: u64,
    /// Primitives the GPU did not draw (empty/clipped, reserved or unknown
    /// formats — the software renderer draws nothing for these either).
    pub skipped: u64,
    /// Ops lost because the record was full (`Gs::hw_dropped`).
    pub dropped: u64,
    /// GPU submissions waited for (`HwReport::submits`).
    pub submits: u64,
    /// Records dispatched (`HwReport::dispatches`).
    pub dispatches: u64,
    /// Time in GPU submissions/copies incl. waiting, and in `draw` overall (ns).
    pub gpu_ns: u64,
    pub draw_ns: u64,
}

/// Replays a `Gs` in hardware replay mode on the GPU (see the module doc).
pub struct HwGs {
    raster: HwRaster<'static>,
    device: String,
    vram: Vec<u32>,
    clut: Vec<u32>,
    pub stats: HwGsStats,
}

impl HwGs {
    /// Opens a headless Vulkan device for the rasterizer. The device lives
    /// until the process ends (it is leaked once per run, so the rasterizer
    /// can borrow it for `'static`).
    pub fn new() -> Result<HwGs> {
        let gpu: &'static Gpu = Box::leak(Box::new(Gpu::headless()?));
        HwGs::with_gpu(gpu)
    }

    /// Uses an existing device (tests share one).
    pub fn with_gpu(gpu: &'static Gpu) -> Result<HwGs> {
        Ok(HwGs {
            raster: HwRaster::new(gpu)?,
            device: gpu.device_name().to_string(),
            vram: vec![0; VRAM_WORDS],
            clut: vec![0; CLUT_WORDS],
            stats: HwGsStats::default(),
        })
    }

    /// The Vulkan device's name.
    pub fn device_name(&self) -> &str {
        &self.device
    }

    /// Switches `gs` to hardware replay mode and takes its current VRAM and
    /// CLUT as the base of the first chunk.
    pub fn attach(&mut self, gs: &mut Gs) -> Result<()> {
        if gs.vram.len() != VRAM_WORDS || gs.clut.len() != CLUT_WORDS {
            return Err(VkError::Unsupported("GS VRAM/CLUT size".into()));
        }
        gs.set_hw_replay(true).map_err(VkError::Unsupported)?;
        self.vram.copy_from_slice(&gs.vram);
        self.clut.copy_from_slice(&gs.clut);
        Ok(())
    }

    /// Replays the ops `gs` recorded since the last flush and writes the
    /// resulting VRAM and CLUT back into it. Call at the end of every run
    /// chunk (`Session::set_gs_flush`), before reading a frame.
    pub fn flush(&mut self, gs: &mut Gs) -> Result<()> {
        let Some(ops) = gs.record.as_mut().map(std::mem::take) else {
            return Err(VkError::Unsupported(
                "GS is not recording (attach first)".into(),
            ));
        };
        self.stats.flushes += 1;
        self.stats.dropped = gs.hw_dropped;
        if ops.is_empty() {
            return Ok(());
        }
        let r = self.raster.draw(&mut self.vram, &mut self.clut, &ops)?;
        self.stats.drawn += r.drawn as u64;
        self.stats.skipped += r.skipped_count as u64;
        self.stats.submits += r.submits as u64;
        self.stats.dispatches += r.dispatches as u64;
        self.stats.gpu_ns += r.gpu_ns;
        self.stats.draw_ns += r.total_ns;
        gs.vram.copy_from_slice(&self.vram);
        gs.clut.copy_from_slice(&self.clut);
        Ok(())
    }
}
