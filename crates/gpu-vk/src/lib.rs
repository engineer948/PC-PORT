//! Vulkan presentation layer (D68, SCHEDULE 9).
//!
//! Shows the RGBA8 frame of the GS software renderer (`gpu-ps2`, D39) in a
//! window, or renders it offscreen and reads it back (tests, CI). Both paths
//! record the same commands ([`record_frame`]): copy the frame from a staging
//! buffer into a frame image, clear the target black, then scale the frame into
//! [`target_rect`] as [`PresentOptions`] say (D81): nearest or linear blit, or
//! FSR 1 (two compute shaders, `fsrpass`, checked against [`fsr`]).
//!
//! Hardware rasterisation of GS primitives (D70, SCHEDULE 10): a compute
//! shader draws recorded draw calls ([`hwpack`]) into a mirror of GS local
//! memory ([`hwraster`]).
//!
//! The Vulkan loader is opened at run time (`ash` feature `loaded`): the tool
//! builds and runs headless on machines without Vulkan; [`Gpu::headless`] then
//! returns [`VkError::NoLoader`]. One frame in flight, Vulkan 1.0 only.

pub mod fsr;
mod fsrpass;
pub mod hwbatch;
pub mod hwgs;
pub mod hwpack;
pub mod hwraster;

use ash::vk;
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::ffi::{c_char, CStr};

/// Largest frame dimension accepted (Vulkan 1.0 guarantees 4096 for 2D images).
pub const MAX_DIM: u32 = 4096;

#[derive(Debug, thiserror::Error)]
pub enum VkError {
    #[error("Vulkan loader not found: {0}")]
    NoLoader(String),
    #[error("no Vulkan device with a graphics queue{0}")]
    NoDevice(&'static str),
    #[error("{what} failed: {result}")]
    Vk {
        what: &'static str,
        result: vk::Result,
    },
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("bad frame: {0}")]
    BadFrame(String),
}

pub type Result<T> = std::result::Result<T, VkError>;

fn vkr<T>(what: &'static str, r: std::result::Result<T, vk::Result>) -> Result<T> {
    r.map_err(|result| VkError::Vk { what, result })
}

/// A rectangle in target pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// The largest rectangle with the source's aspect ratio (square pixels) that
/// fits `dst`, centred; the rest is letterbox. Sizes round down, offsets
/// round down. A zero-sized source or target gives an empty rectangle.
pub fn fit_rect(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Rect {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Rect {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        };
    }
    let (sw, sh, dw, dh) = (src_w as u64, src_h as u64, dst_w as u64, dst_h as u64);
    // Width-bound if src_w / src_h >= dst_w / dst_h.
    let (w, h) = if sw * dh >= dw * sh {
        (dw, (sh * dw / sw).max(1))
    } else {
        ((sw * dh / sh).max(1), dh)
    };
    Rect {
        x: ((dw - w) / 2) as u32,
        y: ((dh - h) / 2) as u32,
        w: w as u32,
        h: h as u32,
    }
}

/// How the frame is scaled into its target rectangle (D81).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Upscale {
    /// Nearest-neighbour blit (the original look; default).
    #[default]
    Nearest,
    /// Bilinear blit.
    Linear,
    /// AMD FSR 1: EASU upscaling + RCAS sharpening ([`fsr`]); `sharpness` in
    /// stops (0 = sharpest, each +1 halves the effect).
    Fsr { sharpness: f32 },
}

/// Shape of the target rectangle (D81).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Aspect {
    /// Square frame pixels (the frame's own width:height; default of the API).
    #[default]
    Square,
    /// A fixed display aspect ratio, e.g. 4:3 (a PS2 on a TV) or 16:9.
    Ratio(u32, u32),
    /// The whole target.
    Stretch,
}

/// Presentation options (D81). `Default` = nearest + square pixels, the D68
/// behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PresentOptions {
    pub upscale: Upscale,
    pub aspect: Aspect,
}

/// The rectangle the frame is drawn into: [`fit_rect`] with the frame's size
/// (`Square`), with the ratio (`Ratio`), or the whole target (`Stretch`).
pub fn target_rect(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32, aspect: Aspect) -> Rect {
    match aspect {
        Aspect::Square => fit_rect(src_w, src_h, dst_w, dst_h),
        Aspect::Ratio(a, b) => fit_rect(a, b, dst_w, dst_h),
        Aspect::Stretch => fit_rect(dst_w, dst_h, dst_w, dst_h),
    }
}

fn check_frame(rgba: &[u8], w: u32, h: u32) -> Result<()> {
    if w == 0 || h == 0 || w > MAX_DIM || h > MAX_DIM {
        return Err(VkError::BadFrame(format!("size {w}x{h}")));
    }
    if rgba.len() as u64 != w as u64 * h as u64 * 4 {
        return Err(VkError::BadFrame(format!(
            "{} bytes for {w}x{h} RGBA8",
            rgba.len()
        )));
    }
    Ok(())
}

/// Instance, device, one graphics queue, one command buffer, one fence and the
/// frame upload resources. Shared by the offscreen and the window path.
pub struct Gpu {
    // Field order = nothing; destruction is explicit in `Drop`.
    entry: ash::Entry,
    instance: ash::Instance,
    phys: vk::PhysicalDevice,
    pub(crate) device: ash::Device,
    pub(crate) queue: vk::Queue,
    pool: vk::CommandPool,
    pub(crate) cmd: vk::CommandBuffer,
    pub(crate) fence: vk::Fence,
    mem_props: vk::PhysicalDeviceMemoryProperties,
    upload: Option<Upload>,
    fsr: Option<fsrpass::FsrPass>,
    device_name: String,
    has_int64: bool,
}

/// Staging buffer (host-visible, persistently mapped) + device frame image.
struct Upload {
    w: u32,
    h: u32,
    buf: vk::Buffer,
    buf_mem: vk::DeviceMemory,
    ptr: *mut u8,
    image: vk::Image,
    image_mem: vk::DeviceMemory,
    /// Storage view of `image` (FSR reads the frame through it).
    view: vk::ImageView,
}

const FRAME_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;

fn load_entry() -> Result<ash::Entry> {
    // SAFETY: loading the system Vulkan loader library; its initialisation
    // code is trusted like any system graphics library.
    unsafe { ash::Entry::load() }.map_err(|e| VkError::NoLoader(e.to_string()))
}

fn has_ext(list: &[vk::ExtensionProperties], name: &CStr) -> bool {
    list.iter()
        .any(|e| e.extension_name_as_c_str().is_ok_and(|n| n == name))
}

impl Gpu {
    /// A device without any surface, for offscreen rendering.
    pub fn headless() -> Result<Gpu> {
        let entry = load_entry()?;
        Gpu::create(entry, &[], |_, _, _| true)
    }

    /// Whether the device has `shaderInt64` (enabled when present; D70).
    pub fn has_int64(&self) -> bool {
        self.has_int64
    }

    /// Name of the chosen physical device (for logs).
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    fn create(
        entry: ash::Entry,
        surface_exts: &[*const c_char],
        can_present: impl Fn(&ash::Instance, vk::PhysicalDevice, u32) -> bool,
    ) -> Result<Gpu> {
        // SAFETY: all calls follow the Vulkan valid-usage rules: create infos
        // point to live data for the duration of each call, and every created
        // object is destroyed exactly once (on error paths below or in Drop).
        unsafe {
            let avail = entry
                .enumerate_instance_extension_properties(None)
                .unwrap_or_default();
            let mut exts: Vec<*const c_char> = surface_exts.to_vec();
            let mut flags = vk::InstanceCreateFlags::empty();
            // MoltenVK (macOS) is only listed with portability enumeration.
            if has_ext(&avail, ash::khr::portability_enumeration::NAME) {
                exts.push(ash::khr::portability_enumeration::NAME.as_ptr());
                flags |= vk::InstanceCreateFlags::ENUMERATE_PORTABILITY_KHR;
            }
            let app = vk::ApplicationInfo::default()
                .application_name(c"pc-port")
                .engine_name(c"pc-port")
                .api_version(vk::API_VERSION_1_0);
            let ici = vk::InstanceCreateInfo::default()
                .application_info(&app)
                .enabled_extension_names(&exts)
                .flags(flags);
            let instance = match entry.create_instance(&ici, None) {
                Ok(i) => i,
                // A loader without any installed driver (e.g. CI runners
                // without a GPU) = no device, not a failure.
                Err(vk::Result::ERROR_INCOMPATIBLE_DRIVER) => {
                    return Err(VkError::NoDevice(" (no Vulkan driver installed)"))
                }
                Err(result) => {
                    return Err(VkError::Vk {
                        what: "vkCreateInstance",
                        result,
                    })
                }
            };
            // `entry` (the loader) must outlive `destroy_instance` below.
            match Gpu::with_instance(entry.clone(), instance.clone(), surface_exts, can_present) {
                Ok(g) => Ok(g),
                Err(e) => {
                    instance.destroy_instance(None);
                    Err(e)
                }
            }
        }
    }

    /// # Safety
    /// `instance` must be live and is owned by the result (destroyed by the
    /// caller on error).
    unsafe fn with_instance(
        entry: ash::Entry,
        instance: ash::Instance,
        surface_exts: &[*const c_char],
        can_present: impl Fn(&ash::Instance, vk::PhysicalDevice, u32) -> bool,
    ) -> Result<Gpu> {
        let phys_list = vkr(
            "vkEnumeratePhysicalDevices",
            instance.enumerate_physical_devices(),
        )?;
        // (rank, device, queue family): discrete > integrated > virtual > CPU.
        let mut best: Option<(u32, vk::PhysicalDevice, u32)> = None;
        for &pd in &phys_list {
            let props = instance.get_physical_device_properties(pd);
            let rank = match props.device_type {
                vk::PhysicalDeviceType::DISCRETE_GPU => 4,
                vk::PhysicalDeviceType::INTEGRATED_GPU => 3,
                vk::PhysicalDeviceType::VIRTUAL_GPU => 2,
                vk::PhysicalDeviceType::CPU => 1,
                _ => 0,
            };
            let dev_exts = instance
                .enumerate_device_extension_properties(pd)
                .unwrap_or_default();
            if !surface_exts.is_empty() && !has_ext(&dev_exts, ash::khr::swapchain::NAME) {
                continue;
            }
            let fams = instance.get_physical_device_queue_family_properties(pd);
            // vkCmdBlitImage needs a graphics queue.
            let fam = fams.iter().enumerate().find(|(i, f)| {
                f.queue_flags.contains(vk::QueueFlags::GRAPHICS)
                    && can_present(&instance, pd, *i as u32)
            });
            if let Some((i, _)) = fam {
                if best.is_none_or(|(r, _, _)| rank > r) {
                    best = Some((rank, pd, i as u32));
                }
            }
        }
        let Some((_, phys, queue_family)) = best else {
            return Err(VkError::NoDevice(if surface_exts.is_empty() {
                ""
            } else {
                " that can present to the window"
            }));
        };
        let props = instance.get_physical_device_properties(phys);
        let device_name = props
            .device_name_as_c_str()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dev_exts_avail = instance
            .enumerate_device_extension_properties(phys)
            .unwrap_or_default();
        let mut dev_exts: Vec<*const c_char> = Vec::new();
        if !surface_exts.is_empty() {
            dev_exts.push(ash::khr::swapchain::NAME.as_ptr());
        }
        // Required whenever the implementation exposes it (MoltenVK).
        if has_ext(&dev_exts_avail, ash::khr::portability_subset::NAME) {
            dev_exts.push(ash::khr::portability_subset::NAME.as_ptr());
        }
        let prio = [1.0f32];
        let qci = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family)
            .queue_priorities(&prio)];
        // shaderInt64 is needed by the compute rasterizer (D70) only.
        let has_int64 = instance.get_physical_device_features(phys).shader_int64 == vk::TRUE;
        let features = vk::PhysicalDeviceFeatures::default().shader_int64(has_int64);
        let dci = vk::DeviceCreateInfo::default()
            .queue_create_infos(&qci)
            .enabled_features(&features)
            .enabled_extension_names(&dev_exts);
        let device = vkr("vkCreateDevice", instance.create_device(phys, &dci, None))?;
        let queue = device.get_device_queue(queue_family, 0);
        let mem_props = instance.get_physical_device_memory_properties(phys);
        let mut gpu = Gpu {
            entry,
            instance,
            phys,
            device,
            queue,
            pool: vk::CommandPool::null(),
            cmd: vk::CommandBuffer::null(),
            fence: vk::Fence::null(),
            mem_props,
            upload: None,
            fsr: None,
            device_name,
            has_int64,
        };
        // From here on `Drop` cleans up; keep the instance alive for it by
        // returning errors through a guard that only destroys the device.
        let r = (|| -> Result<()> {
            gpu.pool = vkr(
                "vkCreateCommandPool",
                gpu.device.create_command_pool(
                    &vk::CommandPoolCreateInfo::default()
                        .queue_family_index(queue_family)
                        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                    None,
                ),
            )?;
            gpu.cmd = vkr(
                "vkAllocateCommandBuffers",
                gpu.device.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(gpu.pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                ),
            )?[0];
            // Created signalled: the first wait returns at once.
            gpu.fence = vkr(
                "vkCreateFence",
                gpu.device.create_fence(
                    &vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED),
                    None,
                ),
            )?;
            Ok(())
        })();
        match r {
            Ok(()) => Ok(gpu),
            Err(e) => {
                gpu.destroy_device_objects();
                // The caller destroys the instance; don't let Drop do it too.
                std::mem::forget(gpu);
                Err(e)
            }
        }
    }

    pub(crate) fn find_memory(&self, bits: u32, want: vk::MemoryPropertyFlags) -> Result<u32> {
        (0..self.mem_props.memory_type_count)
            .find(|&i| {
                bits & (1 << i) != 0
                    && self.mem_props.memory_types[i as usize]
                        .property_flags
                        .contains(want)
            })
            .ok_or_else(|| VkError::Unsupported(format!("no memory type with {want:?}")))
    }

    /// A buffer with bound memory of the wanted kind.
    pub(crate) fn create_buffer(
        &self,
        size: u64,
        usage: vk::BufferUsageFlags,
        want: vk::MemoryPropertyFlags,
    ) -> Result<(vk::Buffer, vk::DeviceMemory)> {
        // SAFETY: valid create infos; objects are destroyed on error here or by the caller.
        unsafe {
            let buf = vkr(
                "vkCreateBuffer",
                self.device.create_buffer(
                    &vk::BufferCreateInfo::default()
                        .size(size)
                        .usage(usage)
                        .sharing_mode(vk::SharingMode::EXCLUSIVE),
                    None,
                ),
            )?;
            let req = self.device.get_buffer_memory_requirements(buf);
            let mem = self.find_memory(req.memory_type_bits, want).and_then(|t| {
                vkr(
                    "vkAllocateMemory",
                    self.device.allocate_memory(
                        &vk::MemoryAllocateInfo::default()
                            .allocation_size(req.size)
                            .memory_type_index(t),
                        None,
                    ),
                )
            });
            let mem = match mem {
                Ok(m) => m,
                Err(e) => {
                    self.device.destroy_buffer(buf, None);
                    return Err(e);
                }
            };
            if let Err(e) = vkr(
                "vkBindBufferMemory",
                self.device.bind_buffer_memory(buf, mem, 0),
            ) {
                self.device.destroy_buffer(buf, None);
                self.device.free_memory(mem, None);
                return Err(e);
            }
            Ok((buf, mem))
        }
    }

    /// A device-local 2D RGBA8 image with the given usage.
    pub(crate) fn create_image(
        &self,
        w: u32,
        h: u32,
        usage: vk::ImageUsageFlags,
    ) -> Result<(vk::Image, vk::DeviceMemory)> {
        // SAFETY: as in `create_buffer`.
        unsafe {
            let image = vkr(
                "vkCreateImage",
                self.device.create_image(
                    &vk::ImageCreateInfo::default()
                        .image_type(vk::ImageType::TYPE_2D)
                        .format(FRAME_FORMAT)
                        .extent(vk::Extent3D {
                            width: w,
                            height: h,
                            depth: 1,
                        })
                        .mip_levels(1)
                        .array_layers(1)
                        .samples(vk::SampleCountFlags::TYPE_1)
                        .tiling(vk::ImageTiling::OPTIMAL)
                        .usage(usage)
                        .sharing_mode(vk::SharingMode::EXCLUSIVE)
                        .initial_layout(vk::ImageLayout::UNDEFINED),
                    None,
                ),
            )?;
            let req = self.device.get_image_memory_requirements(image);
            let mem = self
                .find_memory(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
                .and_then(|t| {
                    vkr(
                        "vkAllocateMemory",
                        self.device.allocate_memory(
                            &vk::MemoryAllocateInfo::default()
                                .allocation_size(req.size)
                                .memory_type_index(t),
                            None,
                        ),
                    )
                });
            let mem = match mem {
                Ok(m) => m,
                Err(e) => {
                    self.device.destroy_image(image, None);
                    return Err(e);
                }
            };
            if let Err(e) = vkr(
                "vkBindImageMemory",
                self.device.bind_image_memory(image, mem, 0),
            ) {
                self.device.destroy_image(image, None);
                self.device.free_memory(mem, None);
                return Err(e);
            }
            Ok((image, mem))
        }
    }

    /// Checks that RGBA8 optimal images support blits both ways (always true
    /// for R8G8B8A8_UNORM per the spec's required format table, checked anyway).
    fn check_frame_format(&self) -> Result<()> {
        // SAFETY: `phys` belongs to `instance`.
        let p = unsafe {
            self.instance
                .get_physical_device_format_properties(self.phys, FRAME_FORMAT)
        };
        let need = vk::FormatFeatureFlags::BLIT_SRC | vk::FormatFeatureFlags::BLIT_DST;
        if !p.optimal_tiling_features.contains(need) {
            return Err(VkError::Unsupported(
                "RGBA8 images cannot be blitted".into(),
            ));
        }
        Ok(())
    }

    /// Waits until the previous submission finished (its resources are free).
    pub(crate) fn wait_idle_frame(&self) -> Result<()> {
        // SAFETY: the fence is live.
        unsafe {
            vkr(
                "vkWaitForFences",
                self.device.wait_for_fences(&[self.fence], true, u64::MAX),
            )
        }
    }

    /// Copies `rgba` into the staging buffer (re)creating the upload resources
    /// when the frame size changed. The previous submission must be finished.
    fn stage(&mut self, rgba: &[u8], w: u32, h: u32) -> Result<()> {
        check_frame(rgba, w, h)?;
        if self.upload.as_ref().is_none_or(|u| u.w != w || u.h != h) {
            self.check_frame_format()?;
            self.free_upload();
            let size = w as u64 * h as u64 * 4;
            let (buf, buf_mem) = self.create_buffer(
                size,
                vk::BufferUsageFlags::TRANSFER_SRC,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )?;
            // SAFETY: the memory is host-visible, unmapped, and `size` bytes long.
            let ptr = match unsafe {
                self.device
                    .map_memory(buf_mem, 0, size, vk::MemoryMapFlags::empty())
            } {
                Ok(p) => p as *mut u8,
                Err(result) => {
                    // SAFETY: created just above, never used.
                    unsafe {
                        self.device.destroy_buffer(buf, None);
                        self.device.free_memory(buf_mem, None);
                    }
                    return Err(VkError::Vk {
                        what: "vkMapMemory",
                        result,
                    });
                }
            };
            let usage = vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST
                | vk::ImageUsageFlags::STORAGE;
            let (image, image_mem) = match self.create_image(w, h, usage) {
                Ok(x) => x,
                Err(e) => {
                    // SAFETY: as above.
                    unsafe {
                        self.device.destroy_buffer(buf, None);
                        self.device.free_memory(buf_mem, None);
                    }
                    return Err(e);
                }
            };
            // SAFETY: `image` is live.
            let view = unsafe {
                self.device.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(FRAME_FORMAT)
                        .subresource_range(color_range()),
                    None,
                )
            };
            let view = match view {
                Ok(v) => v,
                Err(result) => {
                    // SAFETY: nothing uses the fresh objects.
                    unsafe {
                        self.device.destroy_image(image, None);
                        self.device.free_memory(image_mem, None);
                        self.device.destroy_buffer(buf, None);
                        self.device.free_memory(buf_mem, None);
                    }
                    return Err(VkError::Vk {
                        what: "vkCreateImageView",
                        result,
                    });
                }
            };
            self.upload = Some(Upload {
                w,
                h,
                buf,
                buf_mem,
                ptr,
                image,
                image_mem,
                view,
            });
        }
        let u = self.upload.as_ref().expect("created above");
        // SAFETY: `ptr` maps exactly w*h*4 coherent bytes, checked against
        // `rgba.len()`; the GPU is not reading it (previous fence waited).
        unsafe { std::ptr::copy_nonoverlapping(rgba.as_ptr(), u.ptr, rgba.len()) };
        Ok(())
    }

    fn free_upload(&mut self) {
        if let Some(u) = self.upload.take() {
            // SAFETY: the GPU no longer uses these (callers waited on the fence).
            unsafe {
                self.device.unmap_memory(u.buf_mem);
                self.device.destroy_buffer(u.buf, None);
                self.device.free_memory(u.buf_mem, None);
                self.device.destroy_image_view(u.view, None);
                self.device.destroy_image(u.image, None);
                self.device.free_memory(u.image_mem, None);
            }
        }
    }

    fn destroy_device_objects(&mut self) {
        // SAFETY: called once, after all GPU work finished; null handles are ignored by Vulkan.
        unsafe {
            let _ = self.device.device_wait_idle();
            self.fsr = None;
            self.free_upload();
            self.device.destroy_fence(self.fence, None);
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_device(None);
        }
    }

    /// For `Upscale::Fsr`: creates the FSR pipelines on first use and sizes
    /// their intermediate images for the target rectangle. Needs the frame
    /// staged and the previous submission finished.
    fn prepare_fsr(&mut self, tw: u32, th: u32, opts: &PresentOptions) -> Result<()> {
        if !matches!(opts.upscale, Upscale::Fsr { .. }) {
            return Ok(());
        }
        let u = self.upload.as_ref().expect("staged");
        let r = target_rect(u.w, u.h, tw, th, opts.aspect);
        if r.w == 0 || r.h == 0 {
            return Ok(());
        }
        let view = u.view;
        let mut f = match self.fsr.take() {
            Some(f) => f,
            None => fsrpass::FsrPass::new(self)?,
        };
        let res = f.prepare(self, view, r);
        self.fsr = Some(f);
        res
    }

    /// Renders `rgba` (w×h) into an `out_w`×`out_h` target exactly as the
    /// window path does (letterbox + nearest blit) and reads the target back
    /// as tightly packed RGBA8.
    pub fn render_offscreen(
        &mut self,
        rgba: &[u8],
        w: u32,
        h: u32,
        out_w: u32,
        out_h: u32,
    ) -> Result<Vec<u8>> {
        self.render_offscreen_with(rgba, w, h, out_w, out_h, PresentOptions::default())
    }

    /// [`Gpu::render_offscreen`] with explicit presentation options (D81):
    /// the frame goes into [`target_rect`] of the target, scaled by
    /// `opts.upscale`; the rest stays black.
    pub fn render_offscreen_with(
        &mut self,
        rgba: &[u8],
        w: u32,
        h: u32,
        out_w: u32,
        out_h: u32,
        opts: PresentOptions,
    ) -> Result<Vec<u8>> {
        if out_w == 0 || out_h == 0 || out_w > MAX_DIM || out_h > MAX_DIM {
            return Err(VkError::BadFrame(format!("target size {out_w}x{out_h}")));
        }
        self.wait_idle_frame()?;
        self.stage(rgba, w, h)?;
        self.prepare_fsr(out_w, out_h, &opts)?;
        let size = out_w as u64 * out_h as u64 * 4;
        let usage = vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST;
        let (target, target_mem) = self.create_image(out_w, out_h, usage)?;
        let rb = self.create_buffer(
            size,
            vk::BufferUsageFlags::TRANSFER_DST,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        );
        let (rb, rb_mem) = match rb {
            Ok(x) => x,
            Err(e) => {
                // SAFETY: created above, unused.
                unsafe {
                    self.device.destroy_image(target, None);
                    self.device.free_memory(target_mem, None);
                }
                return Err(e);
            }
        };
        let r = self.offscreen_inner(target, out_w, out_h, rb, rb_mem, size, &opts);
        // SAFETY: `offscreen_inner` waited for the GPU (or nothing was submitted).
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device.destroy_image(target, None);
            self.device.free_memory(target_mem, None);
            self.device.destroy_buffer(rb, None);
            self.device.free_memory(rb_mem, None);
        }
        r
    }

    #[allow(clippy::too_many_arguments)]
    fn offscreen_inner(
        &mut self,
        target: vk::Image,
        out_w: u32,
        out_h: u32,
        rb: vk::Buffer,
        rb_mem: vk::DeviceMemory,
        size: u64,
        opts: &PresentOptions,
    ) -> Result<Vec<u8>> {
        let u = self.upload.as_ref().expect("staged");
        let dev = &self.device;
        // SAFETY: the command buffer is idle (fence waited); every handle is live.
        unsafe {
            vkr(
                "vkResetCommandBuffer",
                dev.reset_command_buffer(self.cmd, vk::CommandBufferResetFlags::empty()),
            )?;
            vkr(
                "vkBeginCommandBuffer",
                dev.begin_command_buffer(
                    self.cmd,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                ),
            )?;
            record_frame(
                dev,
                self.cmd,
                u,
                self.fsr.as_ref(),
                opts,
                target,
                out_w,
                out_h,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::AccessFlags::TRANSFER_READ,
                vk::PipelineStageFlags::TRANSFER,
            );
            dev.cmd_copy_image_to_buffer(
                self.cmd,
                target,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                rb,
                &[vk::BufferImageCopy::default()
                    .image_subresource(color_layers())
                    .image_extent(vk::Extent3D {
                        width: out_w,
                        height: out_h,
                        depth: 1,
                    })],
            );
            // Make the transfer write visible to the host read below.
            dev.cmd_pipeline_barrier(
                self.cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::HOST,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .dst_access_mask(vk::AccessFlags::HOST_READ)],
                &[],
                &[],
            );
            vkr("vkEndCommandBuffer", dev.end_command_buffer(self.cmd))?;
            vkr("vkResetFences", dev.reset_fences(&[self.fence]))?;
            let cmds = [self.cmd];
            vkr(
                "vkQueueSubmit",
                dev.queue_submit(
                    self.queue,
                    &[vk::SubmitInfo::default().command_buffers(&cmds)],
                    self.fence,
                ),
            )?;
            self.wait_idle_frame()?;
            let p = vkr(
                "vkMapMemory",
                dev.map_memory(rb_mem, 0, size, vk::MemoryMapFlags::empty()),
            )? as *const u8;
            let out = std::slice::from_raw_parts(p, size as usize).to_vec();
            dev.unmap_memory(rb_mem);
            Ok(out)
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        self.destroy_device_objects();
        // SAFETY: all child objects are destroyed.
        unsafe { self.instance.destroy_instance(None) };
        let _ = &self.entry; // the loader library stays loaded until here
    }
}

fn color_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    }
}

fn color_layers() -> vk::ImageSubresourceLayers {
    vk::ImageSubresourceLayers {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        mip_level: 0,
        base_array_layer: 0,
        layer_count: 1,
    }
}

#[allow(clippy::too_many_arguments)]
fn barrier(
    dev: &ash::Device,
    cmd: vk::CommandBuffer,
    image: vk::Image,
    (old, new): (vk::ImageLayout, vk::ImageLayout),
    (src_access, dst_access): (vk::AccessFlags, vk::AccessFlags),
    (src_stage, dst_stage): (vk::PipelineStageFlags, vk::PipelineStageFlags),
) {
    let b = vk::ImageMemoryBarrier::default()
        .old_layout(old)
        .new_layout(new)
        .src_access_mask(src_access)
        .dst_access_mask(dst_access)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(color_range());
    // SAFETY: `cmd` is recording; `image` is live.
    unsafe {
        dev.cmd_pipeline_barrier(
            cmd,
            src_stage,
            dst_stage,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[b],
        )
    };
}

/// Records: staging buffer → frame image, clear `target` black, nearest blit
/// of the frame into [`fit_rect`] of the target, then move the target to
/// `final_layout` for the consumer (`final_access`/`final_stage`). The target's
/// previous contents are discarded (old layout UNDEFINED).
#[allow(clippy::too_many_arguments)]
fn record_frame(
    dev: &ash::Device,
    cmd: vk::CommandBuffer,
    u: &Upload,
    fsr_pass: Option<&fsrpass::FsrPass>,
    opts: &PresentOptions,
    target: vk::Image,
    tw: u32,
    th: u32,
    final_layout: vk::ImageLayout,
    final_access: vk::AccessFlags,
    final_stage: vk::PipelineStageFlags,
) {
    use vk::{AccessFlags as A, ImageLayout as L, PipelineStageFlags as S};
    // Frame image: discard old contents, receive the staging copy. The previous
    // frame's blit read it; the fence wait covers that, the barrier orders it.
    barrier(
        dev,
        cmd,
        u.image,
        (L::UNDEFINED, L::TRANSFER_DST_OPTIMAL),
        (A::empty(), A::TRANSFER_WRITE),
        (S::TRANSFER, S::TRANSFER),
    );
    // SAFETY (all commands below): `cmd` is recording, handles are live,
    // regions lie inside the images (w,h and tw,th are their extents).
    unsafe {
        dev.cmd_copy_buffer_to_image(
            cmd,
            u.buf,
            u.image,
            L::TRANSFER_DST_OPTIMAL,
            &[vk::BufferImageCopy::default()
                .image_subresource(color_layers())
                .image_extent(vk::Extent3D {
                    width: u.w,
                    height: u.h,
                    depth: 1,
                })],
        );
    }
    let r = target_rect(u.w, u.h, tw, th, opts.aspect);
    let fsr_sharpness = match opts.upscale {
        Upscale::Fsr { sharpness } if r.w > 0 && r.h > 0 => Some(sharpness),
        _ => None,
    };
    // The image the blit reads, its size, and the filter.
    let (src_image, src_size, filter) = match (fsr_sharpness, fsr_pass) {
        (Some(sharpness), Some(f)) => {
            f.record(cmd, u.image, (u.w, u.h), r, sharpness);
            // EASU + RCAS produced a rect-sized image: 1:1 blit.
            (f.output(), (r.w, r.h), vk::Filter::NEAREST)
        }
        _ => {
            barrier(
                dev,
                cmd,
                u.image,
                (L::TRANSFER_DST_OPTIMAL, L::TRANSFER_SRC_OPTIMAL),
                (A::TRANSFER_WRITE, A::TRANSFER_READ),
                (S::TRANSFER, S::TRANSFER),
            );
            let filter = match opts.upscale {
                Upscale::Linear => vk::Filter::LINEAR,
                _ => vk::Filter::NEAREST,
            };
            (u.image, (u.w, u.h), filter)
        }
    };
    // Target: discard, clear black (letterbox), then blit over the clear.
    barrier(
        dev,
        cmd,
        target,
        (L::UNDEFINED, L::TRANSFER_DST_OPTIMAL),
        (A::empty(), A::TRANSFER_WRITE),
        (S::TOP_OF_PIPE, S::TRANSFER),
    );
    unsafe {
        dev.cmd_clear_color_image(
            cmd,
            target,
            L::TRANSFER_DST_OPTIMAL,
            &vk::ClearColorValue {
                float32: [0.0, 0.0, 0.0, 1.0],
            },
            &[color_range()],
        );
    }
    // Clear and blit both write the target: order them (write-after-write).
    barrier(
        dev,
        cmd,
        target,
        (L::TRANSFER_DST_OPTIMAL, L::TRANSFER_DST_OPTIMAL),
        (A::TRANSFER_WRITE, A::TRANSFER_WRITE),
        (S::TRANSFER, S::TRANSFER),
    );
    if r.w > 0 && r.h > 0 {
        let blit = vk::ImageBlit {
            src_subresource: color_layers(),
            src_offsets: [
                vk::Offset3D { x: 0, y: 0, z: 0 },
                vk::Offset3D {
                    x: src_size.0 as i32,
                    y: src_size.1 as i32,
                    z: 1,
                },
            ],
            dst_subresource: color_layers(),
            dst_offsets: [
                vk::Offset3D {
                    x: r.x as i32,
                    y: r.y as i32,
                    z: 0,
                },
                vk::Offset3D {
                    x: (r.x + r.w) as i32,
                    y: (r.y + r.h) as i32,
                    z: 1,
                },
            ],
        };
        unsafe {
            dev.cmd_blit_image(
                cmd,
                src_image,
                L::TRANSFER_SRC_OPTIMAL,
                target,
                L::TRANSFER_DST_OPTIMAL,
                &[blit],
                filter,
            );
        }
    }
    barrier(
        dev,
        cmd,
        target,
        (L::TRANSFER_DST_OPTIMAL, final_layout),
        (A::TRANSFER_WRITE, final_access),
        (S::TRANSFER, final_stage),
    );
}

/// A window surface + swapchain on top of a [`Gpu`]. Presents with FIFO
/// (VSync; always supported), one frame in flight.
pub struct WindowPresenter {
    surface_fn: ash::khr::surface::Instance,
    swapchain_fn: ash::khr::swapchain::Device,
    surface: vk::SurfaceKHR,
    swapchain: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    extent: vk::Extent2D,
    /// Signalled by acquire, waited by the submit.
    acquired: vk::Semaphore,
    /// One per swapchain image: signalled by the submit, waited by present.
    rendered: Vec<vk::Semaphore>,
    window_size: (u32, u32),
    options: PresentOptions,
    stale: bool,
    // Last: dropped after everything above was destroyed in `Drop`.
    gpu: Gpu,
}

/// What [`WindowPresenter::present`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presented {
    Shown,
    /// Nothing shown: window minimised or swapchain being recreated.
    Skipped,
}

impl WindowPresenter {
    /// Creates instance, surface, device and swapchain for a window.
    ///
    /// # Safety
    /// The handles must stay valid until the presenter is dropped.
    pub unsafe fn new(
        display: RawDisplayHandle,
        window: RawWindowHandle,
        size: (u32, u32),
    ) -> Result<WindowPresenter> {
        let entry = load_entry()?;
        let exts = vkr(
            "enumerate surface extensions",
            ash_window::enumerate_required_extensions(display),
        )?;
        // The surface must exist before the device is chosen (present
        // support), but the instance is created inside `Gpu::create`: create
        // a first surface lazily from the instance passed to the closure.
        let surface_cell = std::cell::Cell::new(vk::SurfaceKHR::null());
        let surface_err = std::cell::Cell::new(None);
        let gpu = Gpu::create(entry.clone(), exts, |inst, pd, fam| {
            let sfn = ash::khr::surface::Instance::new(&entry, inst);
            if surface_cell.get() == vk::SurfaceKHR::null() {
                match ash_window::create_surface(&entry, inst, display, window, None) {
                    Ok(s) => surface_cell.set(s),
                    Err(e) => {
                        surface_err.set(Some(e));
                        return false;
                    }
                }
            }
            sfn.get_physical_device_surface_support(pd, fam, surface_cell.get())
                .unwrap_or(false)
        });
        let gpu = match gpu {
            Ok(g) => g,
            Err(e) => {
                // `Gpu::create` destroyed its instance; a surface created from
                // it is gone with it (leak at worst, never a double free).
                return Err(match surface_err.get() {
                    Some(result) => VkError::Vk {
                        what: "create window surface",
                        result,
                    },
                    None => e,
                });
            }
        };
        let surface = surface_cell.get();
        let surface_fn = ash::khr::surface::Instance::new(&gpu.entry, &gpu.instance);
        let swapchain_fn = ash::khr::swapchain::Device::new(&gpu.instance, &gpu.device);
        let mut p = WindowPresenter {
            surface_fn,
            swapchain_fn,
            surface,
            swapchain: vk::SwapchainKHR::null(),
            images: Vec::new(),
            extent: vk::Extent2D::default(),
            acquired: vk::Semaphore::null(),
            rendered: Vec::new(),
            window_size: size,
            options: PresentOptions::default(),
            stale: true,
            gpu,
        };
        p.acquired = vkr(
            "vkCreateSemaphore",
            p.gpu
                .device
                .create_semaphore(&vk::SemaphoreCreateInfo::default(), None),
        )?;
        p.recreate()?;
        Ok(p)
    }

    pub fn gpu(&self) -> &Gpu {
        &self.gpu
    }

    /// Sets how frames are scaled and shaped from the next `present` on (D81).
    pub fn set_options(&mut self, opts: PresentOptions) {
        self.options = opts;
    }

    /// Tell the presenter the window's new inner size (pixels).
    pub fn resize(&mut self, w: u32, h: u32) {
        self.window_size = (w, h);
        self.stale = true;
    }

    fn destroy_swapchain_objects(&mut self) {
        let dev = &self.gpu.device;
        // SAFETY: called with the device idle.
        unsafe {
            for s in self.rendered.drain(..) {
                dev.destroy_semaphore(s, None);
            }
            self.swapchain_fn.destroy_swapchain(self.swapchain, None);
        }
        self.swapchain = vk::SwapchainKHR::null();
        self.images.clear();
    }

    fn recreate(&mut self) -> Result<()> {
        // SAFETY: the device is idle while the swapchain is replaced; all
        // handles belong to this presenter.
        unsafe {
            vkr("vkDeviceWaitIdle", self.gpu.device.device_wait_idle())?;
            let caps = vkr(
                "surface capabilities",
                self.surface_fn
                    .get_physical_device_surface_capabilities(self.gpu.phys, self.surface),
            )?;
            if !caps
                .supported_usage_flags
                .contains(vk::ImageUsageFlags::TRANSFER_DST)
            {
                return Err(VkError::Unsupported(
                    "window images cannot be transfer destinations".into(),
                ));
            }
            let extent = if caps.current_extent.width != u32::MAX {
                caps.current_extent
            } else {
                vk::Extent2D {
                    width: self
                        .window_size
                        .0
                        .clamp(caps.min_image_extent.width, caps.max_image_extent.width),
                    height: self
                        .window_size
                        .1
                        .clamp(caps.min_image_extent.height, caps.max_image_extent.height),
                }
            };
            self.destroy_swapchain_objects();
            self.extent = extent;
            if extent.width == 0 || extent.height == 0 {
                // Minimised: keep `stale` so the next present retries.
                return Ok(());
            }
            let formats = vkr(
                "surface formats",
                self.surface_fn
                    .get_physical_device_surface_formats(self.gpu.phys, self.surface),
            )?;
            let format = pick_format(&formats, |f| {
                self.gpu
                    .instance
                    .get_physical_device_format_properties(self.gpu.phys, f)
                    .optimal_tiling_features
                    .contains(vk::FormatFeatureFlags::BLIT_DST)
            })
            .ok_or_else(|| VkError::Unsupported("no blittable window format".into()))?;
            let mut count = caps.min_image_count + 1;
            if caps.max_image_count != 0 {
                count = count.min(caps.max_image_count);
            }
            let alpha = [
                vk::CompositeAlphaFlagsKHR::OPAQUE,
                vk::CompositeAlphaFlagsKHR::INHERIT,
                vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
                vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
            ]
            .into_iter()
            .find(|a| caps.supported_composite_alpha.contains(*a))
            .unwrap_or(vk::CompositeAlphaFlagsKHR::OPAQUE);
            let sci = vk::SwapchainCreateInfoKHR::default()
                .surface(self.surface)
                .min_image_count(count)
                .image_format(format.format)
                .image_color_space(format.color_space)
                .image_extent(extent)
                .image_array_layers(1)
                .image_usage(vk::ImageUsageFlags::TRANSFER_DST)
                .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
                .pre_transform(caps.current_transform)
                .composite_alpha(alpha)
                .present_mode(vk::PresentModeKHR::FIFO)
                .clipped(true);
            self.swapchain = vkr(
                "vkCreateSwapchainKHR",
                self.swapchain_fn.create_swapchain(&sci, None),
            )?;
            self.images = vkr(
                "vkGetSwapchainImagesKHR",
                self.swapchain_fn.get_swapchain_images(self.swapchain),
            )?;
            for _ in 0..self.images.len() {
                let s = vkr(
                    "vkCreateSemaphore",
                    self.gpu
                        .device
                        .create_semaphore(&vk::SemaphoreCreateInfo::default(), None),
                )?;
                self.rendered.push(s);
            }
            self.stale = false;
            Ok(())
        }
    }

    /// Shows `rgba` (w×h), letterboxed into the window.
    pub fn present(&mut self, rgba: &[u8], w: u32, h: u32) -> Result<Presented> {
        check_frame(rgba, w, h)?;
        if self.stale {
            self.recreate()?;
        }
        if self.swapchain == vk::SwapchainKHR::null() {
            return Ok(Presented::Skipped);
        }
        self.gpu.wait_idle_frame()?;
        // SAFETY: swapchain and semaphore are live; `acquired` is unsignalled
        // (every successful acquire is followed by a submit that waits on it).
        let idx = unsafe {
            self.swapchain_fn.acquire_next_image(
                self.swapchain,
                u64::MAX,
                self.acquired,
                vk::Fence::null(),
            )
        };
        let idx = match idx {
            Ok((i, suboptimal)) => {
                if suboptimal {
                    self.stale = true;
                }
                i
            }
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                self.stale = true;
                return Ok(Presented::Skipped);
            }
            Err(result) => {
                return Err(VkError::Vk {
                    what: "vkAcquireNextImageKHR",
                    result,
                })
            }
        };
        // From here on a submit must happen (it consumes `acquired`).
        self.gpu.stage(rgba, w, h)?;
        self.gpu
            .prepare_fsr(self.extent.width, self.extent.height, &self.options)?;
        let target = self.images[idx as usize];
        let rendered = self.rendered[idx as usize];
        let g = &self.gpu;
        let dev = &g.device;
        // SAFETY: the command buffer is idle (fence waited); handles are live.
        unsafe {
            vkr(
                "vkResetCommandBuffer",
                dev.reset_command_buffer(g.cmd, vk::CommandBufferResetFlags::empty()),
            )?;
            vkr(
                "vkBeginCommandBuffer",
                dev.begin_command_buffer(
                    g.cmd,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                ),
            )?;
            record_frame(
                dev,
                g.cmd,
                g.upload.as_ref().expect("staged"),
                g.fsr.as_ref(),
                &self.options,
                target,
                self.extent.width,
                self.extent.height,
                vk::ImageLayout::PRESENT_SRC_KHR,
                vk::AccessFlags::empty(),
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
            );
            vkr("vkEndCommandBuffer", dev.end_command_buffer(g.cmd))?;
            vkr("vkResetFences", dev.reset_fences(&[g.fence]))?;
            let waits = [self.acquired];
            // The swapchain image may still be read by the presentation
            // engine until `acquired` signals; our first access is the
            // UNDEFINED→TRANSFER_DST barrier at TOP_OF_PIPE→TRANSFER, so wait
            // at TRANSFER.
            let stages = [vk::PipelineStageFlags::TRANSFER];
            let cmds = [g.cmd];
            let signals = [rendered];
            vkr(
                "vkQueueSubmit",
                dev.queue_submit(
                    g.queue,
                    &[vk::SubmitInfo::default()
                        .wait_semaphores(&waits)
                        .wait_dst_stage_mask(&stages)
                        .command_buffers(&cmds)
                        .signal_semaphores(&signals)],
                    g.fence,
                ),
            )?;
            let swapchains = [self.swapchain];
            let indices = [idx];
            let r = self.swapchain_fn.queue_present(
                g.queue,
                &vk::PresentInfoKHR::default()
                    .wait_semaphores(&signals)
                    .swapchains(&swapchains)
                    .image_indices(&indices),
            );
            match r {
                Ok(false) => {}
                Ok(true) | Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => self.stale = true,
                Err(result) => {
                    return Err(VkError::Vk {
                        what: "vkQueuePresentKHR",
                        result,
                    })
                }
            }
        }
        Ok(Presented::Shown)
    }
}

impl Drop for WindowPresenter {
    fn drop(&mut self) {
        // SAFETY: wait for all work, then destroy children before the surface
        // and the surface before the instance (in `Gpu::drop`).
        unsafe {
            let _ = self.gpu.device.device_wait_idle();
            self.destroy_swapchain_objects();
            self.gpu.device.destroy_semaphore(self.acquired, None);
            self.surface_fn.destroy_surface(self.surface, None);
        }
    }
}

/// Window format: an 8-bit UNORM BGRA/RGBA format if offered and blittable
/// (the frame is already display-referred, so no sRGB encode), else the first
/// blittable format.
fn pick_format(
    formats: &[vk::SurfaceFormatKHR],
    blittable: impl Fn(vk::Format) -> bool,
) -> Option<vk::SurfaceFormatKHR> {
    let pref = [vk::Format::B8G8R8A8_UNORM, vk::Format::R8G8B8A8_UNORM];
    if formats.len() == 1 && formats[0].format == vk::Format::UNDEFINED {
        // Old drivers: any format is fine.
        return Some(vk::SurfaceFormatKHR {
            format: vk::Format::B8G8R8A8_UNORM,
            color_space: formats[0].color_space,
        });
    }
    pref.iter()
        .find_map(|p| {
            formats
                .iter()
                .find(|f| f.format == *p && blittable(f.format))
                .copied()
        })
        .or_else(|| formats.iter().find(|f| blittable(f.format)).copied())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_rect_known_values() {
        // Same size: whole target.
        assert_eq!(
            fit_rect(640, 448, 640, 448),
            Rect {
                x: 0,
                y: 0,
                w: 640,
                h: 448
            }
        );
        // 2x integer scale.
        assert_eq!(
            fit_rect(320, 240, 640, 480),
            Rect {
                x: 0,
                y: 0,
                w: 640,
                h: 480
            }
        );
        // Wider target: pillarbox. 640x448 into 1920x1080: h = 1080, w = 640*1080/448 = 1542.
        assert_eq!(
            fit_rect(640, 448, 1920, 1080),
            Rect {
                x: 189,
                y: 0,
                w: 1542,
                h: 1080
            }
        );
        // Taller target: letterbox. 4x2 into 4x4: w = 4, h = 2, y = 1.
        assert_eq!(
            fit_rect(4, 2, 4, 4),
            Rect {
                x: 0,
                y: 1,
                w: 4,
                h: 2
            }
        );
        // Zero sizes.
        assert_eq!(fit_rect(0, 2, 4, 4).w, 0);
        assert_eq!(fit_rect(4, 2, 4, 0).h, 0);
        // Extreme aspect never gives a zero side.
        assert_eq!(
            fit_rect(4096, 1, 1, 4096),
            Rect {
                x: 0,
                y: 2047,
                w: 1,
                h: 1
            }
        );
    }

    #[test]
    fn target_rect_known_values() {
        // 640×448 frame in a 1920×1080 window.
        let sq = target_rect(640, 448, 1920, 1080, Aspect::Square);
        assert_eq!(sq, fit_rect(640, 448, 1920, 1080));
        assert_eq!((sq.w, sq.h), (1542, 1080));
        // 4:3 → 1440×1080 centred (x = 240).
        let tv = target_rect(640, 448, 1920, 1080, Aspect::Ratio(4, 3));
        assert_eq!(
            tv,
            Rect {
                x: 240,
                y: 0,
                w: 1440,
                h: 1080
            }
        );
        // 16:9 fills a 16:9 window.
        let wide = target_rect(640, 448, 1920, 1080, Aspect::Ratio(16, 9));
        assert_eq!(
            wide,
            Rect {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080
            }
        );
        // 16:9 in a 4:3 window → letterbox top/bottom.
        let lb = target_rect(640, 448, 800, 600, Aspect::Ratio(16, 9));
        assert_eq!(
            lb,
            Rect {
                x: 0,
                y: 75,
                w: 800,
                h: 450
            }
        );
        assert_eq!(
            target_rect(640, 448, 333, 777, Aspect::Stretch),
            Rect {
                x: 0,
                y: 0,
                w: 333,
                h: 777
            }
        );
        assert_eq!(target_rect(640, 448, 0, 10, Aspect::Stretch).w, 0);
    }

    #[test]
    fn fit_rect_property_fits_and_touches() {
        let mut x = 0x1234_5678_9abc_def0u64;
        let mut next = |m: u32| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % m as u64) as u32 + 1
        };
        for _ in 0..10_000 {
            let (sw, sh, dw, dh) = (next(4096), next(4096), next(4096), next(4096));
            let r = fit_rect(sw, sh, dw, dh);
            assert!(
                r.x + r.w <= dw && r.y + r.h <= dh,
                "{sw}x{sh} in {dw}x{dh}: {r:?}"
            );
            // Touches both sides of at least one axis.
            assert!(r.w == dw || r.h == dh, "{sw}x{sh} in {dw}x{dh}: {r:?}");
            // Centred (offsets differ by at most one pixel on each side).
            assert!((dw - r.w - r.x).abs_diff(r.x) <= 1 && (dh - r.h - r.y).abs_diff(r.y) <= 1);
            // Aspect error below one pixel: |w*sh - h*sw| < max(sw, sh).
            let err = (r.w as u64 * sh as u64).abs_diff(r.h as u64 * sw as u64);
            assert!(
                err < sw.max(sh) as u64 || r.w == 1 || r.h == 1,
                "{sw}x{sh} in {dw}x{dh}: {r:?}"
            );
        }
    }

    #[test]
    fn pick_format_prefers_unorm_bgra() {
        let f = |format| vk::SurfaceFormatKHR {
            format,
            color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
        };
        let list = [f(vk::Format::B8G8R8A8_SRGB), f(vk::Format::B8G8R8A8_UNORM)];
        assert_eq!(
            pick_format(&list, |_| true).unwrap().format,
            vk::Format::B8G8R8A8_UNORM
        );
        // Not blittable → fall back to the first blittable one.
        assert_eq!(
            pick_format(&list, |x| x == vk::Format::B8G8R8A8_SRGB)
                .unwrap()
                .format,
            vk::Format::B8G8R8A8_SRGB
        );
        assert!(pick_format(&list, |_| false).is_none());
        assert_eq!(
            pick_format(&[f(vk::Format::UNDEFINED)], |_| false)
                .unwrap()
                .format,
            vk::Format::B8G8R8A8_UNORM
        );
    }

    #[test]
    fn bad_frames_are_rejected() {
        assert!(check_frame(&[0; 16], 2, 2).is_ok());
        assert!(check_frame(&[0; 15], 2, 2).is_err());
        assert!(check_frame(&[], 0, 0).is_err());
        assert!(check_frame(&[0; 4], 1, 1).is_ok());
        let big = (MAX_DIM + 1) as usize * 4;
        assert!(check_frame(&vec![0; big], MAX_DIM + 1, 1).is_err());
    }
}
