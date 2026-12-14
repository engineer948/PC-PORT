// SPDX-License-Identifier: GPL-3.0-or-later
//! GPU side of FSR 1 (D81): the compute pipelines `fsr_easu.comp` and
//! `fsr_rcas.comp` and their intermediate RGBA8 storage images, sized like the
//! target rectangle. The CPU oracle is [`crate::fsr`].

use crate::{barrier, color_range, fsr, vkr, Gpu, Rect, Result, VkError, FRAME_FORMAT};
use ash::vk;

const EASU_SPV: &[u8] = include_bytes!("../shaders/fsr_easu.comp.spv");
const RCAS_SPV: &[u8] = include_bytes!("../shaders/fsr_rcas.comp.spv");

/// An intermediate storage image with its view.
struct Img {
    image: vk::Image,
    mem: vk::DeviceMemory,
    view: vk::ImageView,
}

pub(crate) struct FsrPass {
    dev: ash::Device,
    shaders: [vk::ShaderModule; 2],
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipes: [vk::Pipeline; 2],
    pool: vk::DescriptorPool,
    /// `[EASU, RCAS]`: binding 0 = input, binding 1 = output.
    sets: [vk::DescriptorSet; 2],
    size: (u32, u32),
    /// EASU output / RCAS output (rect-sized).
    mid: Option<Img>,
    out: Option<Img>,
}

impl FsrPass {
    pub(crate) fn new(gpu: &Gpu) -> Result<FsrPass> {
        let mut s = FsrPass {
            dev: gpu.device.clone(),
            shaders: [vk::ShaderModule::null(); 2],
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            pipes: [vk::Pipeline::null(); 2],
            pool: vk::DescriptorPool::null(),
            sets: [vk::DescriptorSet::null(); 2],
            size: (0, 0),
            mid: None,
            out: None,
        };
        // On error `Drop` destroys whatever exists (null handles are skipped).
        s.init()?;
        Ok(s)
    }

    fn init(&mut self) -> Result<()> {
        let dev = self.dev.clone();
        // SAFETY: valid create infos; handles are stored at once so `Drop` frees them.
        unsafe {
            for (i, spv) in [EASU_SPV, RCAS_SPV].into_iter().enumerate() {
                let code = ash::util::read_spv(&mut std::io::Cursor::new(spv))
                    .map_err(|e| VkError::Unsupported(format!("bad SPIR-V: {e}")))?;
                self.shaders[i] = vkr(
                    "vkCreateShaderModule",
                    dev.create_shader_module(
                        &vk::ShaderModuleCreateInfo::default().code(&code),
                        None,
                    ),
                )?;
            }
            let binds = [0, 1].map(|b| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(b)
                    .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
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
            let layouts = [self.set_layout, self.set_layout];
            let push = [vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
                .offset(0)
                .size(16)];
            self.layout = vkr(
                "vkCreatePipelineLayout",
                dev.create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default()
                        .set_layouts(&layouts[..1])
                        .push_constant_ranges(&push),
                    None,
                ),
            )?;
            for i in 0..2 {
                let stage = vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::COMPUTE)
                    .module(self.shaders[i])
                    .name(c"main");
                let p = dev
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
                self.pipes[i] = p[0];
            }
            let sizes = [vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_IMAGE)
                .descriptor_count(4)];
            self.pool = vkr(
                "vkCreateDescriptorPool",
                dev.create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(2)
                        .pool_sizes(&sizes),
                    None,
                ),
            )?;
            let sets = vkr(
                "vkAllocateDescriptorSets",
                dev.allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(self.pool)
                        .set_layouts(&layouts),
                ),
            )?;
            self.sets = [sets[0], sets[1]];
        }
        Ok(())
    }

    fn make_img(&self, gpu: &Gpu, w: u32, h: u32, extra: vk::ImageUsageFlags) -> Result<Img> {
        let (image, mem) = gpu.create_image(w, h, vk::ImageUsageFlags::STORAGE | extra)?;
        // SAFETY: `image` is live; on failure it is released here.
        let view = unsafe {
            self.dev.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(FRAME_FORMAT)
                    .subresource_range(color_range()),
                None,
            )
        };
        match view {
            Ok(view) => Ok(Img { image, mem, view }),
            Err(result) => {
                // SAFETY: nothing uses the fresh image.
                unsafe {
                    self.dev.destroy_image(image, None);
                    self.dev.free_memory(mem, None);
                }
                Err(VkError::Vk {
                    what: "vkCreateImageView",
                    result,
                })
            }
        }
    }

    fn free_imgs(&mut self) {
        // SAFETY: callers waited for the GPU.
        unsafe {
            for i in [self.mid.take(), self.out.take()].into_iter().flatten() {
                self.dev.destroy_image_view(i.view, None);
                self.dev.destroy_image(i.image, None);
                self.dev.free_memory(i.mem, None);
            }
        }
        self.size = (0, 0);
    }

    /// Makes the intermediate images match `rect` (recreated only when its
    /// size changes) and points both descriptor sets at the current images.
    /// The previous submission must have finished.
    pub(crate) fn prepare(
        &mut self,
        gpu: &Gpu,
        frame_view: vk::ImageView,
        rect: Rect,
    ) -> Result<()> {
        if self.size != (rect.w, rect.h) || self.mid.is_none() {
            self.free_imgs();
            self.mid = Some(self.make_img(gpu, rect.w, rect.h, vk::ImageUsageFlags::empty())?);
            self.out =
                Some(self.make_img(gpu, rect.w, rect.h, vk::ImageUsageFlags::TRANSFER_SRC)?);
            self.size = (rect.w, rect.h);
        }
        let mid = self.mid.as_ref().expect("created").view;
        let out = self.out.as_ref().expect("created").view;
        let info = |v| {
            [vk::DescriptorImageInfo::default()
                .image_view(v)
                .image_layout(vk::ImageLayout::GENERAL)]
        };
        let (a, b, c, d) = (info(frame_view), info(mid), info(mid), info(out));
        fn w(
            set: vk::DescriptorSet,
            binding: u32,
            i: &[vk::DescriptorImageInfo],
        ) -> vk::WriteDescriptorSet<'_> {
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(binding)
                .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                .image_info(i)
        }
        let writes = [
            w(self.sets[0], 0, &a),
            w(self.sets[0], 1, &b),
            w(self.sets[1], 0, &c),
            w(self.sets[1], 1, &d),
        ];
        // SAFETY: the sets are idle (fence waited), views are live.
        unsafe { self.dev.update_descriptor_sets(&writes, &[]) };
        Ok(())
    }

    /// The RCAS output image (valid after [`FsrPass::prepare`]).
    pub(crate) fn output(&self) -> vk::Image {
        self.out.as_ref().expect("prepared").image
    }

    /// Records EASU + RCAS from `frame` (`fw`×`fh`, in TRANSFER_DST layout
    /// after the staging copy) into the output image, which ends in
    /// TRANSFER_SRC_OPTIMAL for the final 1:1 blit.
    pub(crate) fn record(
        &self,
        cmd: vk::CommandBuffer,
        frame: vk::Image,
        (fw, fh): (u32, u32),
        rect: Rect,
        sharpness: f32,
    ) {
        use vk::{AccessFlags as A, ImageLayout as L, PipelineStageFlags as S};
        let dev = &self.dev;
        let mid = self.mid.as_ref().expect("prepared").image;
        let out = self.out.as_ref().expect("prepared").image;
        barrier(
            dev,
            cmd,
            frame,
            (L::TRANSFER_DST_OPTIMAL, L::GENERAL),
            (A::TRANSFER_WRITE, A::SHADER_READ),
            (S::TRANSFER, S::COMPUTE_SHADER),
        );
        for img in [mid, out] {
            barrier(
                dev,
                cmd,
                img,
                (L::UNDEFINED, L::GENERAL),
                (A::empty(), A::SHADER_READ | A::SHADER_WRITE),
                (S::TOP_OF_PIPE, S::COMPUTE_SHADER),
            );
        }
        let groups = (rect.w.div_ceil(8), rect.h.div_ceil(8));
        let con = fsr::easu_con(fw, fh, rect.w, rect.h);
        let mut easu_push = [0u8; 16];
        for (i, v) in con.iter().enumerate() {
            easu_push[i * 4..i * 4 + 4].copy_from_slice(&v.to_ne_bytes());
        }
        let rcas_push = fsr::rcas_con(sharpness).to_ne_bytes();
        // SAFETY: `cmd` is recording; pipelines, sets and images are live.
        unsafe {
            let bind = |i: usize, push: &[u8]| {
                dev.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipes[i]);
                dev.cmd_bind_descriptor_sets(
                    cmd,
                    vk::PipelineBindPoint::COMPUTE,
                    self.layout,
                    0,
                    &[self.sets[i]],
                    &[],
                );
                dev.cmd_push_constants(cmd, self.layout, vk::ShaderStageFlags::COMPUTE, 0, push);
                dev.cmd_dispatch(cmd, groups.0, groups.1, 1);
            };
            bind(0, &easu_push);
            // EASU wrote `mid`; RCAS reads it (clamped neighbour fetches).
            barrier(
                dev,
                cmd,
                mid,
                (L::GENERAL, L::GENERAL),
                (A::SHADER_WRITE, A::SHADER_READ),
                (S::COMPUTE_SHADER, S::COMPUTE_SHADER),
            );
            bind(1, &rcas_push);
        }
        barrier(
            dev,
            cmd,
            out,
            (L::GENERAL, L::TRANSFER_SRC_OPTIMAL),
            (A::SHADER_WRITE, A::TRANSFER_READ),
            (S::COMPUTE_SHADER, S::TRANSFER),
        );
    }
}

impl Drop for FsrPass {
    fn drop(&mut self) {
        self.free_imgs();
        // SAFETY: the owner waited for the device; null handles are skipped.
        unsafe {
            let dev = &self.dev;
            if self.pool != vk::DescriptorPool::null() {
                dev.destroy_descriptor_pool(self.pool, None);
            }
            for p in self.pipes {
                if p != vk::Pipeline::null() {
                    dev.destroy_pipeline(p, None);
                }
            }
            if self.layout != vk::PipelineLayout::null() {
                dev.destroy_pipeline_layout(self.layout, None);
            }
            if self.set_layout != vk::DescriptorSetLayout::null() {
                dev.destroy_descriptor_set_layout(self.set_layout, None);
            }
            for s in self.shaders {
                if s != vk::ShaderModule::null() {
                    dev.destroy_shader_module(s, None);
                }
            }
        }
    }
}
