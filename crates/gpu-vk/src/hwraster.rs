//! Compute rasterizer on a GS VRAM mirror (D70): runs `shaders/raster.comp`
//! over packed draw calls, one dispatch per primitive, in submission order.
//! D72: replays a whole recorded [`GsOp`] stream — runs of draws go to the
//! GPU in one submission, VRAM transfers and CLUT loads between them are
//! applied in order by the shared `gpu-ps2::xfer` code on the mapped buffer
//! (GPU idle), and indexed draws read a CLUT snapshot taken at draw time.

use std::ffi::c_void;

use ash::vk;
use pc_port_gpu_ps2::{xfer, GsOp};

use crate::hwpack::{self, Packed, Skip, PRIM_WORDS};
use crate::{vkr, Gpu, Result, VkError};

const VRAM_WORDS: usize = 1 << 20;
const VRAM_BYTES: u64 = (VRAM_WORDS * 4) as u64;
const REC_BYTES: u64 = (PRIM_WORDS * 4) as u64;
/// Entries per CLUT snapshot.
pub const CLUT_WORDS: usize = 512;
const CLUT_BYTES: u64 = (CLUT_WORDS * 4) as u64;
/// Most skipped calls listed individually in a report; counts stay exact.
const SKIP_LIST_CAP: usize = 4096;
/// A record covers at most 2048×2048 pixels = 256×256 work groups (lines:
/// up to 4096 × 1 = 512 groups wide).
const MAX_GROUPS: u32 = 512;

/// What one [`HwRaster::draw`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HwReport {
    /// Draw calls rasterized on the GPU.
    pub drawn: usize,
    /// Draw calls not handled (index into the op stream, reason); capped at
    /// 4096 entries.
    pub skipped: Vec<(usize, Skip)>,
    /// Exact number of skipped calls (may exceed `skipped.len()`).
    pub skipped_count: usize,
    /// GPU submissions (each waited for): one per run of draws/patches between
    /// local copies and CLUT loads, plus copies back to the host (D82).
    pub submits: usize,
    /// Host→local image ops applied on the GPU as patches.
    pub patches: usize,
    /// Records dispatched (primitives, image uploads, patches).
    pub dispatches: usize,
    /// Wall time in GPU submissions and copies, waiting included (ns).
    pub gpu_ns: u64,
    /// Wall time of the whole `draw` call (ns); minus `gpu_ns` = CPU work.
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
    vram_ptr: *mut u32,
    stage_buf: vk::Buffer,
    stage_mem: vk::DeviceMemory,
    /// The staging copy has changes the device buffer lacks.
    host_dirty: bool,
    /// The device buffer has changes the staging copy lacks.
    dev_dirty: bool,
    prims_buf: vk::Buffer,
    prims_mem: vk::DeviceMemory,
    prims_ptr: *mut u32,
    prims_cap: usize, // records
    clut_buf: vk::Buffer,
    clut_mem: vk::DeviceMemory,
    clut_ptr: *mut u32,
    clut_cap: usize, // snapshots
    /// Submissions in the current `draw` call.
    submits: usize,
    /// Records dispatched and GPU wall time in the current `draw` call.
    dispatches: usize,
    gpu_ns: u64,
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
            host_dirty: false,
            dev_dirty: false,
            prims_buf: vk::Buffer::null(),
            prims_mem: vk::DeviceMemory::null(),
            prims_ptr: std::ptr::null_mut(),
            prims_cap: 0,
            clut_buf: vk::Buffer::null(),
            clut_mem: vk::DeviceMemory::null(),
            clut_ptr: std::ptr::null_mut(),
            clut_cap: 0,
            submits: 0,
            dispatches: 0,
            gpu_ns: 0,
        };
        // On error `Drop` destroys whatever was created (null handles are skipped).
        s.init()?;
        Ok(s)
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
            let binds = [0, 1, 2].map(|b| {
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
                .size(4)];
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
                .descriptor_count(3)];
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
        self.grow(64, 1)
    }

    /// A host-visible coherent storage buffer, mapped (primitive records,
    /// CLUT snapshots: written by the CPU, read once by the shader).
    fn alloc_mapped(&self, size: u64) -> Result<(vk::Buffer, vk::DeviceMemory, *mut c_void)> {
        use vk::MemoryPropertyFlags as F;
        self.map_new(
            size,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            F::HOST_VISIBLE | F::HOST_COHERENT,
        )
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

    /// Makes the prims buffer hold at least `n` records and the CLUT buffer
    /// `c` snapshots (GPU idle), and points the descriptor set at all three.
    fn grow(&mut self, n: usize, c: usize) -> Result<()> {
        if n > self.prims_cap {
            let cap = n.next_power_of_two();
            let (b, m, p) = self.alloc_mapped(cap as u64 * REC_BYTES)?;
            self.free_prims();
            (self.prims_buf, self.prims_mem, self.prims_ptr) = (b, m, p as *mut u32);
            self.prims_cap = cap;
        }
        let c = c.max(1);
        if c > self.clut_cap {
            let cap = c.next_power_of_two();
            let (b, m, p) = self.alloc_mapped(cap as u64 * CLUT_BYTES)?;
            self.free_cluts();
            (self.clut_buf, self.clut_mem, self.clut_ptr) = (b, m, p as *mut u32);
            self.clut_cap = cap;
        }
        let info = |b: vk::Buffer| {
            [vk::DescriptorBufferInfo::default()
                .buffer(b)
                .range(vk::WHOLE_SIZE)]
        };
        let (vi, pi, ci) = (
            info(self.vram_buf),
            info(self.prims_buf),
            info(self.clut_buf),
        );
        fn write<'a>(
            set: vk::DescriptorSet,
            binding: u32,
            i: &'a [vk::DescriptorBufferInfo; 1],
        ) -> vk::WriteDescriptorSet<'a> {
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(binding)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(i)
        }
        let writes = [
            write(self.set, 0, &vi),
            write(self.set, 1, &pi),
            write(self.set, 2, &ci),
        ];
        // SAFETY: the set is idle (callers waited on the fence); buffers are live.
        unsafe { self.gpu.device.update_descriptor_sets(&writes, &[]) };
        Ok(())
    }

    fn free_prims(&mut self) {
        // SAFETY: the GPU is idle with respect to these (fence waited / dropping).
        unsafe {
            if self.prims_buf != vk::Buffer::null() {
                self.gpu.device.destroy_buffer(self.prims_buf, None);
                self.gpu.device.free_memory(self.prims_mem, None); // also unmaps
            }
        }
        self.prims_buf = vk::Buffer::null();
        self.prims_mem = vk::DeviceMemory::null();
        self.prims_ptr = std::ptr::null_mut();
        self.prims_cap = 0;
    }

    fn free_cluts(&mut self) {
        // SAFETY: the GPU is idle with respect to these (fence waited / dropping).
        unsafe {
            if self.clut_buf != vk::Buffer::null() {
                self.gpu.device.destroy_buffer(self.clut_buf, None);
                self.gpu.device.free_memory(self.clut_mem, None); // also unmaps
            }
        }
        self.clut_buf = vk::Buffer::null();
        self.clut_mem = vk::DeviceMemory::null();
        self.clut_ptr = std::ptr::null_mut();
        self.clut_cap = 0;
    }

    /// Replays `ops` over `vram` (4 MiB of GS words) and `clut` (the 512-entry
    /// CLUT at the start of the stream), in order: draws on the GPU,
    /// transfers and CLUT loads through `gpu-ps2::xfer`. Both are updated in
    /// place. Draws the packer rejects are reported, not drawn.
    pub fn draw(&mut self, vram: &mut [u32], clut: &mut [u32], ops: &[GsOp]) -> Result<HwReport> {
        if vram.len() != VRAM_WORDS || clut.len() != CLUT_WORDS {
            return Err(VkError::Unsupported(format!(
                "VRAM/CLUT must be {VRAM_WORDS}/{CLUT_WORDS} words, got {}/{}",
                vram.len(),
                clut.len()
            )));
        }
        let t_draw = std::time::Instant::now();
        let mut report = HwReport::default();
        // The previous submission (if any) must be done before touching buffers.
        self.gpu.wait_idle_frame()?;
        // SAFETY: the staging mapping is live, coherent, VRAM_BYTES long; the GPU is idle.
        unsafe { std::ptr::copy_nonoverlapping(vram.as_ptr(), self.vram_ptr, VRAM_WORDS) };
        self.host_dirty = true;
        self.dev_dirty = false;
        let mut batch: Vec<Packed> = Vec::new();
        let mut snaps: Vec<u32> = Vec::new();
        // Snapshot index of the current CLUT in `snaps`, if taken.
        let mut slot: Option<u32> = None;
        for (i, op) in ops.iter().enumerate() {
            // Host→local images become VRAM patches on the GPU (D82): no
            // submission, no copy back for the most frequent op.
            if let GsOp::Image {
                blt,
                pos,
                rr,
                first,
                px,
            } = op
            {
                let off = snaps.len();
                report.patches += 1;
                // Usual case: raw pixels, placed by the shader.
                if let Some((recs, n)) =
                    hwpack::image_records(*blt, *pos, *rr, *first, off as u32, px.len())
                {
                    snaps.extend_from_slice(&px[..n]);
                    batch.extend(recs);
                    continue;
                }
                // Rectangle crossing the 2048 edge: unique-word triples.
                let (n, _) = hwpack::image_patch(*blt, *pos, *rr, *first, px, &mut snaps);
                let mut k = 0;
                while k < n {
                    let c = (n - k).min(hwpack::MAX_PATCH);
                    batch.push(hwpack::patch((off + 3 * k) as u32, c as u32));
                    k += c;
                }
                continue;
            }
            let GsOp::Draw(call) = op else {
                self.submit(&batch, &snaps)?;
                self.sync_to_host()?;
                self.host_dirty = true;
                batch.clear();
                snaps.clear();
                slot = None;
                // SAFETY: the GPU is idle (sync waited) and the staging copy is
                // current; nothing else aliases the mapping.
                let mirror = unsafe { std::slice::from_raw_parts_mut(self.vram_ptr, VRAM_WORDS) };
                match op {
                    GsOp::Image { .. } => unreachable!("image ops are patches"),
                    GsOp::Copy { blt, pos, rr } => {
                        xfer::local_copy(mirror, *blt, *pos, *rr);
                    }
                    GsOp::Clut { tex0 } => {
                        xfer::load_clut(mirror, clut, *tex0);
                    }
                    GsOp::Draw(_) => unreachable!(),
                }
                continue;
            };
            match hwpack::pack(call) {
                Ok(mut p) => {
                    if hwpack::uses_clut(&p.words) {
                        let s = *slot.get_or_insert_with(|| {
                            // Snapshots sit at multiples of CLUT_WORDS
                            // (patch data may come before them).
                            let at = snaps.len().next_multiple_of(CLUT_WORDS);
                            snaps.resize(at, 0);
                            snaps.extend_from_slice(clut);
                            (at / CLUT_WORDS) as u32
                        });
                        hwpack::set_clut(&mut p.words, s);
                    }
                    batch.push(p);
                    report.drawn += 1;
                }
                Err(s) => {
                    report.skipped_count += 1;
                    if report.skipped.len() < SKIP_LIST_CAP {
                        report.skipped.push((i, s));
                    }
                }
            }
        }
        self.submit(&batch, &snaps)?;
        self.sync_to_host()?;
        report.submits = std::mem::take(&mut self.submits);
        report.dispatches = std::mem::take(&mut self.dispatches);
        report.gpu_ns = std::mem::take(&mut self.gpu_ns);
        report.total_ns = t_draw.elapsed().as_nanos() as u64;
        // SAFETY: the GPU is idle and the staging copy is current.
        unsafe { std::ptr::copy_nonoverlapping(self.vram_ptr, vram.as_mut_ptr(), VRAM_WORDS) };
        Ok(report)
    }

    /// Copies the device mirror into the staging copy when it is newer
    /// (GPU copy, waited for).
    fn sync_to_host(&mut self) -> Result<()> {
        if !self.dev_dirty {
            return Ok(());
        }
        let t = std::time::Instant::now();
        let r = self.sync_to_host_inner();
        self.gpu_ns += t.elapsed().as_nanos() as u64;
        r
    }

    fn sync_to_host_inner(&mut self) -> Result<()> {
        self.submits += 1;
        let gpu = self.gpu;
        let dev = &gpu.device;
        let cmd = gpu.cmd;
        gpu.wait_idle_frame()?;
        // SAFETY: the command buffer is idle (fence waited); handles are live.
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
            dev.cmd_copy_buffer(
                cmd,
                self.vram_buf,
                self.stage_buf,
                &[vk::BufferCopy::default().size(VRAM_BYTES)],
            );
            let after = [vk::BufferMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::HOST_READ)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .buffer(self.stage_buf)
                .offset(0)
                .size(vk::WHOLE_SIZE)];
            dev.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::HOST,
                vk::DependencyFlags::empty(),
                &[],
                &after,
                &[],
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
        self.dev_dirty = false;
        Ok(())
    }

    /// Runs `packed` on the GPU over the mapped VRAM (one dispatch + barrier
    /// per record) with CLUT snapshots `snaps`, and waits for it.
    fn submit(&mut self, packed: &[Packed], snaps: &[u32]) -> Result<()> {
        if packed.is_empty() {
            return Ok(());
        }
        self.dispatches += packed.len();
        let t = std::time::Instant::now();
        let r = self.submit_inner(packed, snaps);
        self.gpu_ns += t.elapsed().as_nanos() as u64;
        r
    }

    fn submit_inner(&mut self, packed: &[Packed], snaps: &[u32]) -> Result<()> {
        self.submits += 1;
        let gpu = self.gpu;
        gpu.wait_idle_frame()?;
        self.grow(packed.len(), snaps.len().div_ceil(CLUT_WORDS))?;
        // SAFETY: both mappings are live, coherent and large enough
        // (prims_cap records, clut_cap snapshots); the GPU is idle.
        unsafe {
            for (i, p) in packed.iter().enumerate() {
                std::ptr::copy_nonoverlapping(
                    p.words.as_ptr(),
                    self.prims_ptr.add(i * PRIM_WORDS),
                    PRIM_WORDS,
                );
            }
            std::ptr::copy_nonoverlapping(snaps.as_ptr(), self.clut_ptr, snaps.len());
        }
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
            dev.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            dev.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::COMPUTE,
                self.layout,
                0,
                &[self.set],
                &[],
            );
            let buf_barrier = |src, dst, src_stage, dst_stage| {
                let b = [vk::BufferMemoryBarrier::default()
                    .src_access_mask(src)
                    .dst_access_mask(dst)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .buffer(self.vram_buf)
                    .offset(0)
                    .size(vk::WHOLE_SIZE)];
                dev.cmd_pipeline_barrier(
                    cmd,
                    src_stage,
                    dst_stage,
                    vk::DependencyFlags::empty(),
                    &[],
                    &b,
                    &[],
                );
            };
            // Host writes (coherent) are visible to the submission implicitly.
            if self.host_dirty {
                dev.cmd_copy_buffer(
                    cmd,
                    self.stage_buf,
                    self.vram_buf,
                    &[vk::BufferCopy::default().size(VRAM_BYTES)],
                );
                buf_barrier(
                    vk::AccessFlags::TRANSFER_WRITE,
                    vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                );
            }
            for (i, p) in packed.iter().enumerate() {
                dev.cmd_push_constants(
                    cmd,
                    self.layout,
                    vk::ShaderStageFlags::COMPUTE,
                    0,
                    &(i as u32).to_ne_bytes(),
                );
                let gx = p.width.div_ceil(8).min(MAX_GROUPS);
                let gy = p.height.div_ceil(8).min(MAX_GROUPS);
                debug_assert!(p.width <= 4096 && p.height <= 2048);
                dev.cmd_dispatch(cmd, gx, gy, 1);
                buf_barrier(
                    vk::AccessFlags::SHADER_WRITE,
                    vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                );
            }
            // Before a later copy out of (or into) the device mirror.
            buf_barrier(
                vk::AccessFlags::SHADER_WRITE,
                vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::TRANSFER_WRITE,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::TRANSFER,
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
        self.dev_dirty = true;
        Ok(())
    }
}

impl Drop for HwRaster<'_> {
    fn drop(&mut self) {
        let dev = &self.gpu.device;
        // SAFETY: wait for the queue, then destroy each created object once.
        unsafe {
            let _ = dev.device_wait_idle();
            self.free_prims();
            self.free_cluts();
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
