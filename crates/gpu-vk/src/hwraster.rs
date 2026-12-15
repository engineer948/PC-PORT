//! Compute rasterizer on a GS VRAM mirror (D70): runs `shaders/raster.comp`
//! over packed draw calls in GS order. D72: replays a whole recorded
//! [`GsOp`] stream; indexed draws read the CLUT snapshot current at draw
//! time. D86: the whole stream is one submission — image uploads, CLUT
//! loads (into new snapshot slots) and order-independent local copies run
//! on the GPU too, and records are grouped into batches of one dispatch
//! each (`hwbatch`); only order-dependent copies are applied on the CPU
//! (`gpu-ps2::xfer`) between two submissions.

use std::ffi::c_void;

use ash::vk;
use pc_port_gpu_ps2::{xfer, GsOp};

use crate::hwbatch::{self, Batch, Pages, Rect};
use crate::hwpack::{self, Packed, Skip, PRIM_WORDS};
use crate::{vkr, Gpu, Result, VkError};

const VRAM_WORDS: usize = 1 << 20;
const VRAM_BYTES: u64 = (VRAM_WORDS * 4) as u64;
/// Entries per CLUT snapshot.
pub const CLUT_WORDS: usize = 512;
/// Most skipped calls listed individually in a report; counts stay exact.
const SKIP_LIST_CAP: usize = 4096;
/// A record covers at most 2048×2048 pixels = 256×256 work groups (lines:
/// up to 4096 × 1 = 512 groups wide).
const MAX_GROUPS: u32 = 512;
/// Work groups per dispatch row (Vulkan guarantees 65535).
const MAX_DISPATCH_X: u32 = 65535;

/// What one [`HwRaster::draw`] / [`HwRaster::replay`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HwReport {
    /// Draw calls rasterized on the GPU.
    pub drawn: usize,
    /// Draw calls not handled (index into the op stream, reason); capped at
    /// 4096 entries.
    pub skipped: Vec<(usize, Skip)>,
    /// Exact number of skipped calls (may exceed `skipped.len()`).
    pub skipped_count: usize,
    /// GPU submissions (each waited for): one per replay, plus one per
    /// local→local copy that has to run on the CPU (D86).
    pub submits: usize,
    /// Host→local image ops applied on the GPU as patches.
    pub patches: usize,
    /// `vkCmdDispatch` calls = batches of records run in parallel (D86).
    pub dispatches: usize,
    /// Records run (primitives, image uploads, patches, CLUT loads, copies).
    pub records: usize,
    /// Local→local copies applied on the CPU (order-dependent ones).
    pub cpu_copies: usize,
    /// VRAM word ranges the replay may have changed (merged 2048-word
    /// pages, address order); the rest of the mirror is as before.
    pub written: Vec<std::ops::Range<usize>>,
    /// Wall time in GPU submissions and copies, waiting included (ns).
    pub gpu_ns: u64,
    /// Wall time of the whole call (ns); minus `gpu_ns` = CPU work.
    pub total_ns: u64,
}

pub struct HwRaster<'g> {
    gpu: &'g Gpu,
    shader: vk::ShaderModule,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    vram_buf: vk::Buffer,
    vram_mem: vk::DeviceMemory,
    /// The host copy of the mirror: the mapped staging buffer (D82). The
    /// shader works on `vram_buf` in device-local memory; the CPU only ever
    /// touches the staging copy, and GPU copies move data between the two.
    /// After every submission both are equal (D86: one submission records
    /// the copy in, all batches and the copy out).
    vram_ptr: *mut u32,
    stage_buf: vk::Buffer,
    stage_mem: vk::DeviceMemory,
    /// The staging copy has changes the device buffer lacks.
    host_dirty: bool,
    prims: Mapped,
    /// Side data: CLUT snapshots, image pixels, patch triples.
    side: Mapped,
    /// Work lists of the batches (`raster.comp` `Tiles`).
    tiles: Mapped,
    /// Group records into batches (D86); off = one record per dispatch
    /// (tests compare both).
    batching: bool,
}

/// A host-visible, coherent, mapped storage buffer of `cap` u32 words.
struct Mapped {
    buf: vk::Buffer,
    mem: vk::DeviceMemory,
    ptr: *mut u32,
    cap: usize,
}

impl Mapped {
    const NONE: Mapped = Mapped {
        buf: vk::Buffer::null(),
        mem: vk::DeviceMemory::null(),
        ptr: std::ptr::null_mut(),
        cap: 0,
    };

    fn free(&mut self, dev: &ash::Device) {
        // SAFETY: the GPU is idle with respect to this buffer (fence waited / dropping).
        unsafe {
            if self.buf != vk::Buffer::null() {
                dev.destroy_buffer(self.buf, None);
                dev.free_memory(self.mem, None); // also unmaps
            }
        }
        *self = Mapped::NONE;
    }
}

/// The records of one submission, grouped into batches (D86).
struct Seg {
    recs: Vec<Packed>,
    /// Pixel rectangle of each binned draw (`None`: invocation tiles).
    binned: Vec<Option<Rect>>,
    side: Vec<u32>,
    /// Current CLUT snapshot (512-word slot of `side`); slot 0 = the CLUT
    /// the segment started with.
    slot: u32,
    batches: Vec<std::ops::Range<usize>>,
    cur: Batch,
    cur_start: usize,
    /// Pages the records may write.
    pages: Pages,
}

impl Seg {
    fn new(clut: &[u32]) -> Seg {
        Seg {
            recs: Vec::new(),
            binned: Vec::new(),
            side: clut.to_vec(),
            slot: 0,
            batches: Vec::new(),
            cur: Batch::default(),
            cur_start: 0,
            pages: Pages::default(),
        }
    }

    fn push(&mut self, p: Packed, batching: bool) {
        let f = hwbatch::footprint(&p);
        if !batching || !self.cur.fits(&f) {
            self.close();
        }
        self.cur.add(&f);
        self.pages.mark(&f);
        self.binned.push(f.pixel_rect.filter(|_| f.binned));
        self.recs.push(p);
    }

    fn close(&mut self) {
        if self.cur_start < self.recs.len() {
            self.batches.push(self.cur_start..self.recs.len());
            self.cur_start = self.recs.len();
            self.cur = Batch::default();
        }
    }

    /// A fresh 512-word CLUT snapshot slot.
    fn new_slot(&mut self) -> u32 {
        let at = self.side.len().next_multiple_of(CLUT_WORDS);
        self.side.resize(at + CLUT_WORDS, 0);
        (at / CLUT_WORDS) as u32
    }

    /// The work lists (`raster.comp` `Tiles`) and each batch's (first
    /// entry word, entry count).
    fn tiles(&self) -> (Vec<u32>, Vec<(u32, u32)>) {
        let mut entries: Vec<u32> = Vec::new();
        let mut lists: Vec<u32> = Vec::new();
        let mut ranges = Vec::new();
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        for b in &self.batches {
            let first = entries.len();
            pairs.clear();
            for r in b.clone() {
                if let Some(rc) = self.binned[r] {
                    for ty in rc.y0 / 8..=rc.y1 / 8 {
                        for tx in rc.x0 / 8..=rc.x1 / 8 {
                            pairs.push((ty << 16 | tx, r as u32));
                        }
                    }
                } else {
                    let p = &self.recs[r];
                    let gx = p.width.div_ceil(8).min(MAX_GROUPS);
                    let gy = p.height.div_ceil(8).min(MAX_GROUPS);
                    let off = lists.len() as u32;
                    lists.push(r as u32);
                    for ty in 0..gy {
                        for tx in 0..gx {
                            entries.extend_from_slice(&[off, 1, ty << 16 | tx]);
                        }
                    }
                }
            }
            // Stable: records of one tile stay in GS order.
            pairs.sort_by_key(|p| p.0);
            let mut k = 0;
            while k < pairs.len() {
                let key = pairs[k].0;
                let off = lists.len() as u32;
                while k < pairs.len() && pairs[k].0 == key {
                    lists.push(pairs[k].1);
                    k += 1;
                }
                entries.extend_from_slice(&[off, lists.len() as u32 - off, key]);
            }
            ranges.push((first as u32, ((entries.len() - first) / 3) as u32));
        }
        // Lists follow the entries.
        let base = entries.len() as u32;
        for e in entries.chunks_mut(3) {
            e[0] += base;
        }
        entries.extend_from_slice(&lists);
        (entries, ranges)
    }
}

impl<'g> HwRaster<'g> {
    pub fn new(gpu: &'g Gpu) -> Result<Self> {
        if !gpu.has_int64() {
            return Err(VkError::Unsupported("shaderInt64".into()));
        }
        let mut s = HwRaster {
            gpu,
            shader: vk::ShaderModule::null(),
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            pool: vk::DescriptorPool::null(),
            set: vk::DescriptorSet::null(),
            vram_buf: vk::Buffer::null(),
            vram_mem: vk::DeviceMemory::null(),
            vram_ptr: std::ptr::null_mut(),
            stage_buf: vk::Buffer::null(),
            stage_mem: vk::DeviceMemory::null(),
            host_dirty: true,
            prims: Mapped::NONE,
            side: Mapped::NONE,
            tiles: Mapped::NONE,
            batching: true,
        };
        // On error `Drop` destroys whatever was created (null handles are skipped).
        s.init()?;
        Ok(s)
    }

    /// Batching on (default) or off: one record per dispatch, for tests
    /// that compare both (D86).
    pub fn set_batching(&mut self, on: bool) {
        self.batching = on;
    }

    fn init(&mut self) -> Result<()> {
        let dev = &self.gpu.device;
        let code = ash::util::read_spv(&mut std::io::Cursor::new(
            &include_bytes!("../shaders/raster.comp.spv")[..],
        ))
        .map_err(|e| VkError::Unsupported(format!("bad SPIR-V: {e}")))?;
        // SAFETY: valid create infos; handles are stored at once so `Drop` frees them.
        unsafe {
            self.shader = vkr(
                "vkCreateShaderModule",
                dev.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None),
            )?;
            let binds = [0, 1, 2, 3, 4].map(|b| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(b)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
            });
            self.set_layout = vkr(
                "vkCreateDescriptorSetLayout",
                dev.create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default().bindings(&binds),
                    None,
                ),
            )?;
            let layouts = [self.set_layout];
            let push = [vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
                .offset(0)
                .size(8)];
            self.layout = vkr(
                "vkCreatePipelineLayout",
                dev.create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default()
                        .set_layouts(&layouts)
                        .push_constant_ranges(&push),
                    None,
                ),
            )?;
            let stage = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::COMPUTE)
                .module(self.shader)
                .name(c"main");
            let pipes = dev
                .create_compute_pipelines(
                    vk::PipelineCache::null(),
                    &[vk::ComputePipelineCreateInfo::default()
                        .stage(stage)
                        .layout(self.layout)],
                    None,
                )
                .map_err(|(_, result)| VkError::Vk {
                    what: "vkCreateComputePipelines",
                    result,
                })?;
            self.pipeline = pipes[0];
            let sizes = [vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(5)];
            self.pool = vkr(
                "vkCreateDescriptorPool",
                dev.create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(1)
                        .pool_sizes(&sizes),
                    None,
                ),
            )?;
            self.set = vkr(
                "vkAllocateDescriptorSets",
                dev.allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(self.pool)
                        .set_layouts(&layouts),
                ),
            )?[0];
        }
        use vk::BufferUsageFlags as U;
        (self.vram_buf, self.vram_mem) = self.gpu.create_buffer(
            VRAM_BYTES,
            U::STORAGE_BUFFER | U::TRANSFER_SRC | U::TRANSFER_DST,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )?;
        let (b, m, p) = self.alloc_staging(VRAM_BYTES)?;
        (self.stage_buf, self.stage_mem, self.vram_ptr) = (b, m, p as *mut u32);
        self.grow(64 * PRIM_WORDS, CLUT_WORDS, 1024)
    }

    /// A host-visible coherent storage buffer of `words` u32, mapped
    /// (records, side data, work lists: written by the CPU, read by the
    /// shader; CLUT snapshots are also written by the shader and read back).
    fn alloc_mapped(&self, words: usize) -> Result<Mapped> {
        use vk::MemoryPropertyFlags as F;
        let cap = words.next_power_of_two();
        let (buf, mem, p) = self.map_new(
            cap as u64 * 4,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            F::HOST_VISIBLE | F::HOST_COHERENT,
        )?;
        Ok(Mapped {
            buf,
            mem,
            ptr: p as *mut u32,
            cap,
        })
    }

    /// The mapped staging copy of the mirror (transfer source and target),
    /// in cached host memory when available (the CPU reads it).
    fn alloc_staging(&self, size: u64) -> Result<(vk::Buffer, vk::DeviceMemory, *mut c_void)> {
        use vk::MemoryPropertyFlags as F;
        let host = F::HOST_VISIBLE | F::HOST_COHERENT;
        let usage = vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST;
        self.map_new(size, usage, host | F::HOST_CACHED)
            .or_else(|_| self.map_new(size, usage, host))
    }

    /// Creates a buffer in memory with `flags` and maps it whole.
    fn map_new(
        &self,
        size: u64,
        usage: vk::BufferUsageFlags,
        flags: vk::MemoryPropertyFlags,
    ) -> Result<(vk::Buffer, vk::DeviceMemory, *mut c_void)> {
        let (buf, mem) = self.gpu.create_buffer(size, usage, flags)?;
        // SAFETY: the memory is host-visible, unmapped and at least `size` bytes.
        let p = unsafe {
            self.gpu
                .device
                .map_memory(mem, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
        };
        match p {
            Ok(p) => Ok((buf, mem, p)),
            Err(result) => {
                // SAFETY: nothing uses the fresh objects.
                unsafe {
                    self.gpu.device.destroy_buffer(buf, None);
                    self.gpu.device.free_memory(mem, None);
                }
                Err(VkError::Vk {
                    what: "vkMapMemory",
                    result,
                })
            }
        }
    }

    /// Makes the record, side-data and work-list buffers hold at least the
    /// given numbers of words (GPU idle), and points the descriptor set at
    /// the buffers (the side data twice: read-only and write-only views).
    fn grow(&mut self, prims: usize, side: usize, tiles: usize) -> Result<()> {
        let dev = &self.gpu.device;
        if prims > self.prims.cap {
            let m = self.alloc_mapped(prims)?;
            self.prims.free(dev);
            self.prims = m;
        }
        if side > self.side.cap {
            let m = self.alloc_mapped(side)?;
            self.side.free(dev);
            self.side = m;
        }
        if tiles > self.tiles.cap {
            let m = self.alloc_mapped(tiles)?;
            self.tiles.free(dev);
            self.tiles = m;
        }
        let info = |b: vk::Buffer| {
            [vk::DescriptorBufferInfo::default()
                .buffer(b)
                .range(vk::WHOLE_SIZE)]
        };
        let infos = [
            info(self.vram_buf),
            info(self.prims.buf),
            info(self.side.buf),
            info(self.tiles.buf),
            info(self.side.buf),
        ];
        let writes: Vec<_> = infos
            .iter()
            .enumerate()
            .map(|(b, i)| {
                vk::WriteDescriptorSet::default()
                    .dst_set(self.set)
                    .dst_binding(b as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(i)
            })
            .collect();
        // SAFETY: the set is idle (callers waited on the fence); buffers are live.
        unsafe { self.gpu.device.update_descriptor_sets(&writes, &[]) };
        Ok(())
    }

    /// Replays `ops` over `vram` (4 MiB of GS words) and `clut` (the 512-entry
    /// CLUT at the start of the stream), in order: draws, image uploads,
    /// CLUT loads and copies on the GPU (order-dependent copies on the CPU
    /// through `gpu-ps2::xfer`). Both are updated in place. Draws the packer
    /// rejects are reported, not drawn.
    pub fn draw(&mut self, vram: &mut [u32], clut: &mut [u32], ops: &[GsOp]) -> Result<HwReport> {
        self.load(vram)?;
        let r = self.replay(clut, ops)?;
        vram.copy_from_slice(self.mirror());
        Ok(r)
    }

    /// Sets the mirror's contents (4 MiB of GS words) for [`Self::replay`].
    pub fn load(&mut self, vram: &[u32]) -> Result<()> {
        if vram.len() != VRAM_WORDS {
            return Err(VkError::Unsupported(format!(
                "VRAM must be {VRAM_WORDS} words, got {}",
                vram.len()
            )));
        }
        // The previous submission (if any) must be done before touching buffers.
        self.gpu.wait_idle_frame()?;
        // SAFETY: the staging mapping is live, coherent, VRAM_BYTES long; the GPU is idle.
        unsafe { std::ptr::copy_nonoverlapping(vram.as_ptr(), self.vram_ptr, VRAM_WORDS) };
        self.host_dirty = true;
        Ok(())
    }

    /// The mirror as of the end of the last [`Self::replay`] (or [`Self::load`]).
    pub fn mirror(&self) -> &[u32] {
        // SAFETY: the staging mapping is live and VRAM_WORDS long; every
        // replay waits for its submission and leaves the staging copy current.
        unsafe { std::slice::from_raw_parts(self.vram_ptr, VRAM_WORDS) }
    }

    /// Replays `ops` on top of the mirror's current contents (the previous
    /// replay's result, or [`Self::load`]); see [`Self::draw`]. The result
    /// is in [`Self::mirror`]; `clut` (512 entries) is updated in place.
    pub fn replay(&mut self, clut: &mut [u32], ops: &[GsOp]) -> Result<HwReport> {
        if clut.len() != CLUT_WORDS {
            return Err(VkError::Unsupported(format!(
                "CLUT must be {CLUT_WORDS} words, got {}",
                clut.len()
            )));
        }
        let t_draw = std::time::Instant::now();
        let mut report = HwReport::default();
        let batching = self.batching;
        let mut seg = Seg::new(clut);
        let mut written = Pages::default();
        for (i, op) in ops.iter().enumerate() {
            match op {
                // Host→local images become VRAM writes on the GPU (D82).
                GsOp::Image {
                    blt,
                    pos,
                    rr,
                    first,
                    px,
                } => {
                    let off = seg.side.len();
                    report.patches += 1;
                    // Usual case: raw pixels, placed by the shader.
                    if let Some((recs, n)) =
                        hwpack::image_records(*blt, *pos, *rr, *first, off as u32, px.len())
                    {
                        seg.side.extend_from_slice(&px[..n]);
                        for r in recs {
                            seg.push(r, batching);
                        }
                        continue;
                    }
                    // Rectangle crossing the 2048 edge: unique-word triples.
                    let (n, _) = hwpack::image_patch(*blt, *pos, *rr, *first, px, &mut seg.side);
                    let mut k = 0;
                    while k < n {
                        let c = (n - k).min(hwpack::MAX_PATCH);
                        seg.push(hwpack::patch((off + 3 * k) as u32, c as u32), batching);
                        k += c;
                    }
                }
                GsOp::Clut { tex0 } => {
                    // D86: on the GPU into a new snapshot slot.
                    let new = seg.new_slot();
                    seg.push(hwpack::clut_load(*tex0, seg.slot, new), batching);
                    seg.slot = new;
                }
                GsOp::Copy { blt, pos, rr } => {
                    let Some(p) = hwpack::copy_record(*blt, *pos, *rr) else {
                        continue; // unknown formats: nothing is copied
                    };
                    if p.width == 0 || p.height == 0 {
                        continue;
                    }
                    if hwbatch::gpu_copy_ok(&p) {
                        seg.push(p, batching);
                        continue;
                    }
                    // Order-dependent (overlapping or wrapping): on the CPU
                    // between two submissions.
                    written.union(&seg.pages);
                    self.run(&mut seg, clut, &mut report)?;
                    report.cpu_copies += 1;
                    written.all();
                    // SAFETY: the GPU is idle (run waited) and the staging
                    // copy is current; nothing else aliases the mapping.
                    let mirror =
                        unsafe { std::slice::from_raw_parts_mut(self.vram_ptr, VRAM_WORDS) };
                    xfer::local_copy(mirror, *blt, *pos, *rr);
                    self.host_dirty = true;
                    seg = Seg::new(clut);
                }
                GsOp::Draw(call) => match hwpack::pack(call) {
                    Ok(mut p) => {
                        if hwpack::uses_clut(&p.words) {
                            hwpack::set_clut(&mut p.words, seg.slot);
                        }
                        seg.push(p, batching);
                        report.drawn += 1;
                    }
                    Err(s) => {
                        report.skipped_count += 1;
                        if report.skipped.len() < SKIP_LIST_CAP {
                            report.skipped.push((i, s));
                        }
                    }
                },
            }
        }
        written.union(&seg.pages);
        self.run(&mut seg, clut, &mut report)?;
        report.written = written.ranges();
        report.total_ns = t_draw.elapsed().as_nanos() as u64;
        Ok(report)
    }

    /// Runs `seg` in one submission (copy in if needed, every batch with a
    /// barrier between them, copy out) and waits for it; `clut` becomes the
    /// segment's last CLUT snapshot.
    fn run(&mut self, seg: &mut Seg, clut: &mut [u32], report: &mut HwReport) -> Result<()> {
        seg.close();
        if seg.recs.is_empty() {
            return Ok(());
        }
        let t = std::time::Instant::now();
        let r = self.run_inner(seg, clut, report);
        report.gpu_ns += t.elapsed().as_nanos() as u64;
        r
    }

    fn run_inner(&mut self, seg: &Seg, clut: &mut [u32], report: &mut HwReport) -> Result<()> {
        let gpu = self.gpu;
        let (tiles, ranges) = seg.tiles();
        gpu.wait_idle_frame()?;
        self.grow(seg.recs.len() * PRIM_WORDS, seg.side.len(), tiles.len())?;
        // SAFETY: the mappings are live, coherent and at least as large as
        // grown above; the GPU is idle.
        unsafe {
            for (i, p) in seg.recs.iter().enumerate() {
                std::ptr::copy_nonoverlapping(
                    p.words.as_ptr(),
                    self.prims.ptr.add(i * PRIM_WORDS),
                    PRIM_WORDS,
                );
            }
            std::ptr::copy_nonoverlapping(seg.side.as_ptr(), self.side.ptr, seg.side.len());
            std::ptr::copy_nonoverlapping(tiles.as_ptr(), self.tiles.ptr, tiles.len());
        }
        report.submits += 1;
        report.records += seg.recs.len();
        let dev = &gpu.device;
        let cmd = gpu.cmd;
        // SAFETY: the command buffer is idle (fence waited); every handle is live.
        unsafe {
            vkr(
                "vkResetCommandBuffer",
                dev.reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty()),
            )?;
            vkr(
                "vkBeginCommandBuffer",
                dev.begin_command_buffer(
                    cmd,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                ),
            )?;
            let barrier = |src, dst, src_stage, dst_stage| {
                let b = [vk::MemoryBarrier::default()
                    .src_access_mask(src)
                    .dst_access_mask(dst)];
                dev.cmd_pipeline_barrier(
                    cmd,
                    src_stage,
                    dst_stage,
                    vk::DependencyFlags::empty(),
                    &b,
                    &[],
                    &[],
                );
            };
            use vk::AccessFlags as A;
            use vk::PipelineStageFlags as S;
            // Host writes (coherent) are visible to the submission implicitly.
            if self.host_dirty {
                dev.cmd_copy_buffer(
                    cmd,
                    self.stage_buf,
                    self.vram_buf,
                    &[vk::BufferCopy::default().size(VRAM_BYTES)],
                );
                barrier(
                    A::TRANSFER_WRITE,
                    A::SHADER_READ | A::SHADER_WRITE,
                    S::TRANSFER,
                    S::COMPUTE_SHADER,
                );
            }
            dev.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            dev.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::COMPUTE,
                self.layout,
                0,
                &[self.set],
                &[],
            );
            let mut first_batch = true;
            for &(first, count) in &ranges {
                if count == 0 {
                    continue;
                }
                if !first_batch {
                    // Everything an earlier batch wrote (VRAM, CLUT
                    // snapshots) is visible to the next one.
                    barrier(
                        A::SHADER_WRITE,
                        A::SHADER_READ | A::SHADER_WRITE,
                        S::COMPUTE_SHADER,
                        S::COMPUTE_SHADER,
                    );
                }
                first_batch = false;
                let mut pc = [0u8; 8];
                pc[..4].copy_from_slice(&first.to_ne_bytes());
                pc[4..].copy_from_slice(&count.to_ne_bytes());
                dev.cmd_push_constants(cmd, self.layout, vk::ShaderStageFlags::COMPUTE, 0, &pc);
                let gx = count.min(MAX_DISPATCH_X);
                dev.cmd_dispatch(cmd, gx, count.div_ceil(MAX_DISPATCH_X), 1);
                report.dispatches += 1;
            }
            // Copy the pages the records may have written out to the
            // staging copy for the host (the others are equal already).
            barrier(
                A::SHADER_WRITE,
                A::TRANSFER_READ,
                S::COMPUTE_SHADER,
                S::TRANSFER,
            );
            let regions: Vec<vk::BufferCopy> = seg
                .pages
                .ranges()
                .into_iter()
                .map(|r| {
                    vk::BufferCopy::default()
                        .src_offset(r.start as u64 * 4)
                        .dst_offset(r.start as u64 * 4)
                        .size(r.len() as u64 * 4)
                })
                .collect();
            if !regions.is_empty() {
                dev.cmd_copy_buffer(cmd, self.vram_buf, self.stage_buf, &regions);
            }
            barrier(
                A::TRANSFER_WRITE | A::SHADER_WRITE,
                A::HOST_READ,
                S::TRANSFER | S::COMPUTE_SHADER,
                S::HOST,
            );
            vkr("vkEndCommandBuffer", dev.end_command_buffer(cmd))?;
            vkr("vkResetFences", dev.reset_fences(&[gpu.fence]))?;
            let cmds = [cmd];
            vkr(
                "vkQueueSubmit",
                dev.queue_submit(
                    gpu.queue,
                    &[vk::SubmitInfo::default().command_buffers(&cmds)],
                    gpu.fence,
                ),
            )?;
            gpu.wait_idle_frame()?;
        }
        self.host_dirty = false;
        if seg.slot != 0 {
            // SAFETY: the GPU is idle; the slot lies inside the side buffer.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    self.side.ptr.add(seg.slot as usize * CLUT_WORDS),
                    clut.as_mut_ptr(),
                    CLUT_WORDS,
                )
            };
        }
        Ok(())
    }
}

impl Drop for HwRaster<'_> {
    fn drop(&mut self) {
        let dev = &self.gpu.device;
        // SAFETY: wait for the queue, then destroy each created object once.
        unsafe {
            let _ = dev.device_wait_idle();
            self.prims.free(dev);
            self.side.free(dev);
            self.tiles.free(dev);
            if self.vram_buf != vk::Buffer::null() {
                dev.destroy_buffer(self.vram_buf, None);
                dev.free_memory(self.vram_mem, None);
            }
            if self.stage_buf != vk::Buffer::null() {
                dev.destroy_buffer(self.stage_buf, None);
                dev.free_memory(self.stage_mem, None);
            }
            if self.pool != vk::DescriptorPool::null() {
                dev.destroy_descriptor_pool(self.pool, None); // frees the set
            }
            if self.pipeline != vk::Pipeline::null() {
                dev.destroy_pipeline(self.pipeline, None);
            }
            if self.layout != vk::PipelineLayout::null() {
                dev.destroy_pipeline_layout(self.layout, None);
            }
            if self.set_layout != vk::DescriptorSetLayout::null() {
                dev.destroy_descriptor_set_layout(self.set_layout, None);
            }
            if self.shader != vk::ShaderModule::null() {
                dev.destroy_shader_module(self.shader, None);
            }
        }
    }
}
