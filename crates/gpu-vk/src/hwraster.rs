//! Compute rasterizer on a GS VRAM mirror (D70): runs `shaders/raster.comp`
//! over packed draw calls, one dispatch per primitive, in submission order.

use std::ffi::c_void;

use ash::vk;
use pc_port_gpu_ps2::DrawCall;

use crate::hwpack::{self, Skip, PRIM_WORDS};
use crate::{vkr, Gpu, Result, VkError};

const VRAM_WORDS: usize = 1 << 20;
const VRAM_BYTES: u64 = (VRAM_WORDS * 4) as u64;
const REC_BYTES: u64 = (PRIM_WORDS * 4) as u64;
/// Most skipped calls listed individually in a report; counts stay exact.
const SKIP_LIST_CAP: usize = 4096;
/// A record covers at most 2048×2048 pixels = 256×256 work groups.
const MAX_GROUPS: u32 = 256;

/// What one [`HwRaster::draw`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HwReport {
    /// Calls rasterized on the GPU.
    pub drawn: usize,
    /// Calls not handled (index into the input, reason); capped at 4096 entries.
    pub skipped: Vec<(usize, Skip)>,
    /// Exact number of skipped calls (may exceed `skipped.len()`).
    pub skipped_count: usize,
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
    vram_ptr: *mut u32,
    prims_buf: vk::Buffer,
    prims_mem: vk::DeviceMemory,
    prims_ptr: *mut u32,
    prims_cap: usize, // records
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
            prims_buf: vk::Buffer::null(),
            prims_mem: vk::DeviceMemory::null(),
            prims_ptr: std::ptr::null_mut(),
            prims_cap: 0,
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
            let binds = [0, 1].map(|b| {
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
                .descriptor_count(2)];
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
        let (b, m, p) = self.alloc_mapped(VRAM_BYTES)?;
        (self.vram_buf, self.vram_mem, self.vram_ptr) = (b, m, p as *mut u32);
        self.grow_prims(64)
    }

    /// A host-visible coherent storage buffer, mapped.
    fn alloc_mapped(&self, size: u64) -> Result<(vk::Buffer, vk::DeviceMemory, *mut c_void)> {
        let (buf, mem) = self.gpu.create_buffer(
            size,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        )?;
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

    /// Makes the prims buffer hold at least `n` records (GPU idle) and points
    /// the descriptor set at both buffers.
    fn grow_prims(&mut self, n: usize) -> Result<()> {
        if n > self.prims_cap {
            let cap = n.next_power_of_two();
            let (b, m, p) = self.alloc_mapped(cap as u64 * REC_BYTES)?;
            self.free_prims();
            (self.prims_buf, self.prims_mem, self.prims_ptr) = (b, m, p as *mut u32);
            self.prims_cap = cap;
        }
        let vi = [vk::DescriptorBufferInfo::default()
            .buffer(self.vram_buf)
            .range(vk::WHOLE_SIZE)];
        let pi = [vk::DescriptorBufferInfo::default()
            .buffer(self.prims_buf)
            .range(vk::WHOLE_SIZE)];
        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&vi),
            vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&pi),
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

    /// Rasterizes `calls` into `vram` (4 MiB of GS words) on the GPU, in order.
    /// Calls the packer rejects are reported, not drawn.
    pub fn draw(&mut self, vram: &mut [u32], calls: &[DrawCall]) -> Result<HwReport> {
        if vram.len() != VRAM_WORDS {
            return Err(VkError::Unsupported(format!(
                "VRAM must be {VRAM_WORDS} words, got {}",
                vram.len()
            )));
        }
        let mut report = HwReport::default();
        let mut packed = Vec::with_capacity(calls.len());
        for (i, c) in calls.iter().enumerate() {
            match hwpack::pack(c) {
                Ok(p) => packed.push(p),
                Err(s) => {
                    report.skipped_count += 1;
                    if report.skipped.len() < SKIP_LIST_CAP {
                        report.skipped.push((i, s));
                    }
                }
            }
        }
        report.drawn = packed.len();
        if packed.is_empty() {
            return Ok(report);
        }
        let gpu = self.gpu;
        // The previous submission (if any) must be done before touching buffers.
        gpu.wait_idle_frame()?;
        self.grow_prims(packed.len())?;
        // SAFETY: both mappings are live, coherent and large enough
        // (VRAM_BYTES / prims_cap records); the GPU is idle.
        unsafe {
            std::ptr::copy_nonoverlapping(vram.as_ptr(), self.vram_ptr, VRAM_WORDS);
            for (i, p) in packed.iter().enumerate() {
                std::ptr::copy_nonoverlapping(
                    p.words.as_ptr(),
                    self.prims_ptr.add(i * PRIM_WORDS),
                    PRIM_WORDS,
                );
            }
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
                debug_assert!(p.width <= 2048 && p.height <= 2048);
                dev.cmd_dispatch(cmd, gx, gy, 1);
                buf_barrier(
                    vk::AccessFlags::SHADER_WRITE,
                    vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                );
            }
            buf_barrier(
                vk::AccessFlags::SHADER_WRITE,
                vk::AccessFlags::HOST_READ,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::HOST,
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
            // SAFETY (copy): the GPU finished and the host-read barrier ran.
            std::ptr::copy_nonoverlapping(self.vram_ptr, vram.as_mut_ptr(), VRAM_WORDS);
        }
        Ok(report)
    }
}

impl Drop for HwRaster<'_> {
    fn drop(&mut self) {
        let dev = &self.gpu.device;
        // SAFETY: wait for the queue, then destroy each created object once.
        unsafe {
            let _ = dev.device_wait_idle();
            self.free_prims();
            if self.vram_buf != vk::Buffer::null() {
                dev.destroy_buffer(self.vram_buf, None);
                dev.free_memory(self.vram_mem, None);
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
