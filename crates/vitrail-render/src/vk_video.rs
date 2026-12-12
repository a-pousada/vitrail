//! Shared-`VkDevice` Vulkan Video Zero-Copy Bridge (`wgpu-hal` + FFmpeg `AVVulkanDeviceContext`).
//!
//! When supported by the host GPU and compiled with `<libavutil/hwcontext_vulkan.h>` +
//! `<vulkan/vulkan.h>` (`cfg(vitrail_vk_video_zerocopy)`), this module:
//! 1. Opens `wgpu`'s Vulkan `VkDevice` via `wgpu_hal::vulkan::Adapter::open_with_callback`
//!    with Vulkan Video decode extensions + `VIDEO_DECODE` and `TRANSFER`/`COMPUTE` queues
//!    that are 100% disjoint from `wgpu`'s graphics queue (`family 0, queue 0`).
//! 2. Supplies that same `VkDevice` to FFmpeg via `AVVulkanDeviceContext` (eliminating the
//!    duplicate `VkInstance`/`VkDevice`, ~43 MiB `/dev/nvidiactl`, and ~46 FDs per stream).
//! 3. Copies decoded NV12 `AVVkFrame` planes directly in VRAM (`vkCmdCopyImage`) into
//!    `VK_SHARING_MODE_CONCURRENT` `wgpu::Texture` planes (`R8Unorm` + `Rg8Unorm`) with
//!    strict timeline-semaphore + fence synchronization and zero CPU memory traffic.
//!
//! Any unsupported GPU, non-NV12 pixel format, odd dimensions, or GLES fallback seamlessly
//! uses the existing CPU-transfer pipeline.

#[cfg(vitrail_vk_video_zerocopy)]
use anyhow::Context;
use anyhow::{Result, bail};
#[cfg(vitrail_vk_video_zerocopy)]
use ash::vk;
#[cfg(vitrail_vk_video_zerocopy)]
use ash::vk::Handle;
#[cfg(vitrail_vk_video_zerocopy)]
use parking_lot::RawMutex;
#[cfg(vitrail_vk_video_zerocopy)]
use parking_lot::lock_api::RawMutex as RawMutexTrait;
use parking_lot::{Condvar, Mutex};
#[cfg(vitrail_vk_video_zerocopy)]
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tracing::warn;
#[cfg(vitrail_vk_video_zerocopy)]
use tracing::{debug, info};

#[cfg(vitrail_vk_video_zerocopy)]
use ffmpeg_the_third::ffi;

#[cfg(vitrail_vk_video_zerocopy)]
#[repr(C)]
struct VitrailVkQueueFamilySpec {
    idx: i32,
    num: i32,
    flags: u32,
    video_caps: u32,
}

#[cfg(vitrail_vk_video_zerocopy)]
#[repr(C)]
struct VitrailVkDeviceBridgeParams {
    get_proc_addr: vk::PFN_vkGetInstanceProcAddr,
    inst: vk::Instance,
    phys_dev: vk::PhysicalDevice,
    act_dev: vk::Device,
    enabled_inst_extensions: *const *const c_char,
    nb_enabled_inst_extensions: i32,
    enabled_dev_extensions: *const *const c_char,
    nb_enabled_dev_extensions: i32,
    qf: *const VitrailVkQueueFamilySpec,
    nb_qf: i32,
    queue_lock_user_ctx: *mut c_void,
    lock_queue_cb: extern "C" fn(*mut c_void, u32, u32),
    unlock_queue_cb: extern "C" fn(*mut c_void, u32, u32),
    has_sync2: u32,
    has_timeline_sem: u32,
    has_ycbcr: u32,
}

#[cfg(vitrail_vk_video_zerocopy)]
#[repr(C)]
#[derive(Default)]
struct VitrailVkFrameLockInfo {
    sw_format: i32,
    width: i32,
    height: i32,
    num_images: i32,
    is_multiplane: i32,
    images: [u64; 2],
    formats: [u32; 2],
    layouts: [u32; 2],
    access: [u64; 2],
    queue_family: [u32; 2],
    sems: [u64; 2],
    sem_values: [u64; 2],
}

#[cfg(vitrail_vk_video_zerocopy)]
unsafe extern "C" {
    fn vitrail_vk_create_hw_device_ctx(
        params: *const VitrailVkDeviceBridgeParams,
    ) -> *mut ffi::AVBufferRef;

    fn vitrail_vk_frame_lock_nv12(
        frame: *mut ffi::AVFrame,
        out: *mut VitrailVkFrameLockInfo,
    ) -> i32;

    fn vitrail_vk_frame_commit_and_unlock(
        frame: *mut ffi::AVFrame,
        num_images: i32,
        new_layouts: *const u32,
        new_access: *const u64,
        new_sem_values: *const u64,
        update_state: i32,
    );
}

#[cfg(vitrail_vk_video_zerocopy)]
struct QueueLockTable {
    // 64 independent raw mutexes (indexed by queue_family % 64) for FFmpeg queue locking.
    locks: [RawMutex; 64],
}

#[cfg(vitrail_vk_video_zerocopy)]
impl QueueLockTable {
    fn new() -> Box<Self> {
        Box::new(Self {
            locks: std::array::from_fn(|_| RawMutex::INIT),
        })
    }

    fn lock(&self, qf: u32) {
        self.locks[(qf as usize) & 63].lock();
    }

    unsafe fn unlock(&self, qf: u32) {
        unsafe {
            self.locks[(qf as usize) & 63].unlock();
        }
    }
}

#[cfg(vitrail_vk_video_zerocopy)]
extern "C" fn bridge_lock_queue_cb(user_ctx: *mut c_void, qf: u32, _idx: u32) {
    if !user_ctx.is_null() {
        let table = unsafe { &*(user_ctx as *const QueueLockTable) };
        table.lock(qf);
    }
}

#[cfg(vitrail_vk_video_zerocopy)]
extern "C" fn bridge_unlock_queue_cb(user_ctx: *mut c_void, qf: u32, _idx: u32) {
    if !user_ctx.is_null() {
        let table = unsafe { &*(user_ctx as *const QueueLockTable) };
        unsafe {
            table.unlock(qf);
        }
    }
}

#[cfg(vitrail_vk_video_zerocopy)]
struct VkCopyEngine {
    cmd_pool: vk::CommandPool,
    cmd_buf: vk::CommandBuffer,
    fence: vk::Fence,
}

#[cfg(vitrail_vk_video_zerocopy)]
unsafe impl Send for VkCopyEngine {}

/// Shared Vulkan video interop state attached to `GpuContext`.
pub struct VulkanVideoBridge {
    #[cfg(vitrail_vk_video_zerocopy)]
    raw_instance: ash::Instance,
    #[cfg(vitrail_vk_video_zerocopy)]
    raw_device: ash::Device,
    #[cfg(vitrail_vk_video_zerocopy)]
    phys_dev: vk::PhysicalDevice,
    #[cfg(vitrail_vk_video_zerocopy)]
    get_proc_addr: vk::PFN_vkGetInstanceProcAddr,
    #[cfg(vitrail_vk_video_zerocopy)]
    device_api_version: u32,
    #[cfg(vitrail_vk_video_zerocopy)]
    sync2_ext: Option<ash::khr::synchronization2::Device>,
    #[cfg(vitrail_vk_video_zerocopy)]
    wgpu_family: u32,
    #[cfg(vitrail_vk_video_zerocopy)]
    copy_family: u32,
    #[cfg(vitrail_vk_video_zerocopy)]
    copy_queue: vk::Queue,
    #[cfg(vitrail_vk_video_zerocopy)]
    copy_flags: u32,
    #[cfg(vitrail_vk_video_zerocopy)]
    decode_family: u32,
    #[cfg(vitrail_vk_video_zerocopy)]
    decode_flags: u32,
    #[cfg(vitrail_vk_video_zerocopy)]
    decode_video_caps: u32,
    #[cfg(vitrail_vk_video_zerocopy)]
    has_ycbcr: bool,
    #[cfg(vitrail_vk_video_zerocopy)]
    _inst_ext_strings: Vec<CString>,
    #[cfg(vitrail_vk_video_zerocopy)]
    inst_ext_ptrs: Vec<*const c_char>,
    #[cfg(vitrail_vk_video_zerocopy)]
    _dev_ext_strings: Vec<CString>,
    #[cfg(vitrail_vk_video_zerocopy)]
    dev_ext_ptrs: Vec<*const c_char>,
    #[cfg(vitrail_vk_video_zerocopy)]
    queue_locks: Box<QueueLockTable>,
    #[cfg(vitrail_vk_video_zerocopy)]
    copy_engine: Mutex<Option<VkCopyEngine>>,
    alive: AtomicBool,
    active_hw_ctxs: AtomicUsize,
    drain_mu: Mutex<()>,
    drain_cvar: Condvar,
}

// SAFETY: All Vulkan handles in `VulkanVideoBridge` are synchronized via `queue_locks`
// (for FFmpeg & copy submissions) and `copy_engine` mutex; raw C-string pointers point into
// `_inst_ext_strings` / `_dev_ext_strings` owned by `self` and never mutated after construction.
unsafe impl Send for VulkanVideoBridge {}
unsafe impl Sync for VulkanVideoBridge {}

/// RAII wrapper around an FFmpeg `AVBufferRef*` referencing our shared `AVVulkanDeviceContext`.
/// Tracks `active_hw_ctxs` so `VulkanVideoBridge::mark_dead_and_drain()` waits until FFmpeg
/// has released every reference to the shared `VkDevice` before `wgpu::Device` destroys it.
pub struct SharedHwDeviceCtx {
    #[cfg(vitrail_vk_video_zerocopy)]
    raw: *mut ffi::AVBufferRef,
    bridge: Arc<VulkanVideoBridge>,
}

unsafe impl Send for SharedHwDeviceCtx {}

impl SharedHwDeviceCtx {
    #[cfg(vitrail_vk_video_zerocopy)]
    pub fn as_ptr(&self) -> *mut ffi::AVBufferRef {
        self.raw
    }

    pub fn bridge(&self) -> &Arc<VulkanVideoBridge> {
        &self.bridge
    }
}

impl Drop for SharedHwDeviceCtx {
    fn drop(&mut self) {
        #[cfg(vitrail_vk_video_zerocopy)]
        unsafe {
            if !self.raw.is_null() {
                ffi::av_buffer_unref(&mut self.raw);
            }
        }
        let prev = self.bridge.active_hw_ctxs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            let _g = self.bridge.drain_mu.lock();
            self.bridge.drain_cvar.notify_all();
        }
    }
}

/// Refcounted wrapper around an FFmpeg `AVFrame*` holding a decoded `AV_PIX_FMT_VULKAN` frame.
pub struct DecodedVkVideoFrame {
    #[cfg(vitrail_vk_video_zerocopy)]
    raw: *mut ffi::AVFrame,
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub color_matrix_bt601: bool,
    pub full_range: bool,
    bridge: Arc<VulkanVideoBridge>,
}

unsafe impl Send for DecodedVkVideoFrame {}
unsafe impl Sync for DecodedVkVideoFrame {}

impl DecodedVkVideoFrame {
    /// # Safety
    /// `src` must be a valid, non-null `AVFrame*` owned by FFmpeg for the duration of the call.
    #[cfg(vitrail_vk_video_zerocopy)]
    pub unsafe fn clone_from_avframe(
        src: *const ffi::AVFrame,
        seq: u64,
        width: u32,
        height: u32,
        color_matrix_bt601: bool,
        full_range: bool,
        bridge: Arc<VulkanVideoBridge>,
    ) -> Result<Self> {
        if src.is_null() || !bridge.is_alive() {
            bail!("cannot clone AVFrame: null or dead bridge");
        }
        let cloned = unsafe { ffi::av_frame_clone(src) };
        if cloned.is_null() {
            bail!("av_frame_clone failed");
        }
        bridge.active_hw_ctxs.fetch_add(1, Ordering::AcqRel);
        Ok(Self {
            raw: cloned,
            seq,
            width,
            height,
            color_matrix_bt601,
            full_range,
            bridge,
        })
    }

    pub fn bridge(&self) -> &Arc<VulkanVideoBridge> {
        &self.bridge
    }
}

impl Drop for DecodedVkVideoFrame {
    fn drop(&mut self) {
        #[cfg(vitrail_vk_video_zerocopy)]
        unsafe {
            if !self.raw.is_null() {
                ffi::av_frame_free(&mut self.raw);
            }
        }
        let prev = self.bridge.active_hw_ctxs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            let _g = self.bridge.drain_mu.lock();
            self.bridge.drain_cvar.notify_all();
        }
    }
}

impl VulkanVideoBridge {
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    /// Marks the bridge dead (stopping new copies/decodes), waits briefly for any active
    /// FFmpeg `AVVulkanDeviceContext` / `AVFrame` holders to drop, and destroys our internal
    /// Vulkan command pool and fence BEFORE `wgpu::Device` destroys the `VkDevice`.
    pub fn mark_dead_and_drain(&self) {
        self.alive.store(false, Ordering::Release);
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut g = self.drain_mu.lock();
        while self.active_hw_ctxs.load(Ordering::Acquire) > 0 {
            if Instant::now() >= deadline {
                warn!(
                    remaining = self.active_hw_ctxs.load(Ordering::Acquire),
                    "timed out waiting for FFmpeg Vulkan video contexts to drain"
                );
                break;
            }
            let _ = self.drain_cvar.wait_until(&mut g, deadline);
        }
        drop(g);

        #[cfg(vitrail_vk_video_zerocopy)]
        {
            if let Some(engine) = self.copy_engine.lock().take() {
                unsafe {
                    let _ = self
                        .raw_device
                        .wait_for_fences(&[engine.fence], true, 500_000_000);
                    self.raw_device.destroy_fence(engine.fence, None);
                    self.raw_device.destroy_command_pool(engine.cmd_pool, None);
                }
            }
        }
    }

    /// Creates an FFmpeg `AVVulkanDeviceContext` referencing this shared `VkDevice`.
    #[cfg(vitrail_vk_video_zerocopy)]
    pub fn create_ffmpeg_hw_device_ctx(self: &Arc<Self>) -> Option<SharedHwDeviceCtx> {
        if !self.is_alive() {
            return None;
        }
        let mut qfs = Vec::with_capacity(2);
        qfs.push(VitrailVkQueueFamilySpec {
            idx: self.copy_family as i32,
            num: 1,
            flags: self.copy_flags,
            video_caps: 0,
        });
        if self.decode_family != self.copy_family {
            qfs.push(VitrailVkQueueFamilySpec {
                idx: self.decode_family as i32,
                num: 1,
                flags: self.decode_flags,
                video_caps: self.decode_video_caps,
            });
        } else {
            qfs[0].video_caps = self.decode_video_caps;
        }

        let params = VitrailVkDeviceBridgeParams {
            get_proc_addr: self.get_proc_addr,
            inst: self.raw_instance.handle(),
            phys_dev: self.phys_dev,
            act_dev: self.raw_device.handle(),
            enabled_inst_extensions: self.inst_ext_ptrs.as_ptr(),
            nb_enabled_inst_extensions: self.inst_ext_ptrs.len() as i32,
            enabled_dev_extensions: self.dev_ext_ptrs.as_ptr(),
            nb_enabled_dev_extensions: self.dev_ext_ptrs.len() as i32,
            qf: qfs.as_ptr(),
            nb_qf: qfs.len() as i32,
            queue_lock_user_ctx: (&*self.queue_locks as *const QueueLockTable as *mut c_void),
            lock_queue_cb: bridge_lock_queue_cb,
            unlock_queue_cb: bridge_unlock_queue_cb,
            has_sync2: 1,
            has_timeline_sem: 1,
            has_ycbcr: u32::from(self.has_ycbcr),
        };

        let raw = unsafe { vitrail_vk_create_hw_device_ctx(&params) };
        if raw.is_null() {
            warn!(
                "vitrail_vk_create_hw_device_ctx returned NULL; falling back to standalone decoder"
            );
            return None;
        }
        self.active_hw_ctxs.fetch_add(1, Ordering::AcqRel);
        Some(SharedHwDeviceCtx {
            raw,
            bridge: Arc::clone(self),
        })
    }

    #[cfg(not(vitrail_vk_video_zerocopy))]
    pub fn create_ffmpeg_hw_device_ctx(self: &Arc<Self>) -> Option<SharedHwDeviceCtx> {
        None
    }

    /// Creates a `wgpu::Texture` backed by a `VK_SHARING_MODE_CONCURRENT` `VkImage` shared
    /// between `wgpu`'s graphics queue family and our disjoint `copy_family`, initialized so
    /// `wgpu-core`'s internal layout tracker starts cleanly in `COPY_DST` (`TRANSFER_DST_OPTIMAL`).
    #[cfg(vitrail_vk_video_zerocopy)]
    pub fn create_concurrent_plane_texture(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &str,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> Result<wgpu::Texture> {
        if !self.is_alive() {
            bail!("VulkanVideoBridge is no longer alive");
        }
        let vk_format = match format {
            wgpu::TextureFormat::R8Unorm => vk::Format::R8_UNORM,
            wgpu::TextureFormat::Rg8Unorm => vk::Format::R8G8_UNORM,
            other => bail!("unsupported concurrent video plane format: {other:?}"),
        };
        let bpp: u32 = match format {
            wgpu::TextureFormat::R8Unorm => 1,
            wgpu::TextureFormat::Rg8Unorm => 2,
            _ => unreachable!(),
        };

        let families = [self.wgpu_family, self.copy_family];
        let img_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk_format)
            .extent(vk::Extent3D {
                width: width.max(1),
                height: height.max(1),
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST)
            .sharing_mode(vk::SharingMode::CONCURRENT)
            .queue_family_indices(&families)
            .initial_layout(vk::ImageLayout::UNDEFINED);

        let vk_image = unsafe { self.raw_device.create_image(&img_info, None) }
            .context("vkCreateImage for concurrent video plane")?;
        let reqs = unsafe { self.raw_device.get_image_memory_requirements(vk_image) };

        let mem_props = unsafe {
            self.raw_instance
                .get_physical_device_memory_properties(self.phys_dev)
        };
        let mem_type = mem_props
            .memory_types_as_slice()
            .iter()
            .enumerate()
            .find(|(i, mt)| {
                (reqs.memory_type_bits & (1u32 << i)) != 0
                    && mt
                        .property_flags
                        .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
            })
            .map(|(i, _)| i as u32);
        let Some(mem_type_index) = mem_type else {
            unsafe { self.raw_device.destroy_image(vk_image, None) };
            bail!("no DEVICE_LOCAL memory type for video plane image");
        };

        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(vk_image);
        let alloc_info = vk::MemoryAllocateInfo::default()
            .allocation_size(reqs.size)
            .memory_type_index(mem_type_index)
            .push_next(&mut dedicated);
        let memory = match unsafe { self.raw_device.allocate_memory(&alloc_info, None) } {
            Ok(m) => m,
            Err(err) => {
                unsafe { self.raw_device.destroy_image(vk_image, None) };
                return Err(anyhow::anyhow!("vkAllocateMemory for video plane: {err}"));
            }
        };
        if let Err(err) = unsafe { self.raw_device.bind_image_memory(vk_image, memory, 0) } {
            unsafe {
                self.raw_device.free_memory(memory, None);
                self.raw_device.destroy_image(vk_image, None);
            }
            return Err(anyhow::anyhow!("vkBindImageMemory for video plane: {err}"));
        }

        let extent = wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        };
        let hal_desc = wgpu_hal::TextureDescriptor {
            label: Some(label),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUses::RESOURCE | wgpu::TextureUses::COPY_DST,
            memory_flags: wgpu_hal::MemoryFlags::empty(),
            view_formats: vec![],
        };
        let wgpu_desc = wgpu::TextureDescriptor {
            label: Some(label),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        };

        let hal_tex = unsafe {
            let Some(hal_dev) = device.as_hal::<wgpu_hal::api::Vulkan>() else {
                self.raw_device.free_memory(memory, None);
                self.raw_device.destroy_image(vk_image, None);
                bail!("wgpu device is not Vulkan");
            };
            hal_dev.texture_from_raw(
                vk_image,
                &hal_desc,
                None,
                wgpu_hal::vulkan::TextureMemory::Dedicated(memory),
            )
        };
        let texture = unsafe {
            device.create_texture_from_hal::<wgpu_hal::api::Vulkan>(
                hal_tex,
                &wgpu_desc,
                wgpu::TextureUses::UNINITIALIZED,
            )
        };

        // Transition wgpu-core's internal texture tracker out of UNINITIALIZED into COPY_DST
        // (`VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL`) via a 1x1 dummy write so frame 0 is never
        // discarded by an UNDEFINED -> SHADER_READ_ONLY_OPTIMAL barrier on first draw.
        let zero = [0u8; 4];
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &zero[..bpp as usize],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bpp),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());

        Ok(texture)
    }

    #[cfg(not(vitrail_vk_video_zerocopy))]
    pub fn create_concurrent_plane_texture(
        &self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _label: &str,
        _width: u32,
        _height: u32,
        _format: wgpu::TextureFormat,
    ) -> Result<wgpu::Texture> {
        bail!("compiled without Vulkan video zero-copy")
    }

    /// Performs a pure GPU-to-GPU VRAM copy (`vkCmdCopyImage`) from a decoded FFmpeg
    /// `AVVkFrame` (NV12) directly into `tex_y` (`R8Unorm`) and `tex_uv` (`Rg8Unorm`).
    ///
    /// `wgpu_tracked_sampled`:
    /// - `false` on the very first upload after creation (wgpu's tracker is in `TRANSFER_DST_OPTIMAL`),
    /// - `true` on every subsequent upload (wgpu's tracker is in `SHADER_READ_ONLY_OPTIMAL`).
    #[cfg(vitrail_vk_video_zerocopy)]
    #[allow(clippy::too_many_arguments)]
    pub fn copy_nv12_frame_to_planes(
        &self,
        device: &wgpu::Device,
        frame: &DecodedVkVideoFrame,
        tex_y: &wgpu::Texture,
        tex_uv: &wgpu::Texture,
        width: u32,
        height: u32,
        wgpu_tracked_sampled: bool,
    ) -> Result<()> {
        if !self.is_alive() {
            bail!("VulkanVideoBridge is shutting down");
        }
        // Ensure wgpu's graphics queue has finished sampling the previous frame from tex_y/tex_uv
        // so we have full host-synchronized memory/execution visibility before overwriting them.
        let _ = device.poll(wgpu::PollType::wait_indefinitely());

        let (dst_y_img, dst_uv_img) = unsafe {
            let hy = tex_y
                .as_hal::<wgpu_hal::api::Vulkan>()
                .context("tex_y is not Vulkan")?;
            let huv = tex_uv
                .as_hal::<wgpu_hal::api::Vulkan>()
                .context("tex_uv is not Vulkan")?;
            (hy.raw_handle(), huv.raw_handle())
        };

        let mut engine_guard = self.copy_engine.lock();
        let Some(engine) = engine_guard.as_mut() else {
            bail!("VkCopyEngine destroyed");
        };

        let mut info = VitrailVkFrameLockInfo::default();
        let lock_ret = unsafe { vitrail_vk_frame_lock_nv12(frame.raw, &mut info) };
        if lock_ret != 0 {
            bail!("AVVkFrame not eligible for NV12 zero-copy (code={lock_ret})");
        }

        // RAII guard guarantees `unlock_frame` is called on every early return / error path.
        struct FrameLockGuard {
            raw: *mut ffi::AVFrame,
            num_images: i32,
            unlocked: bool,
        }
        impl FrameLockGuard {
            fn commit_and_unlock(
                &mut self,
                new_layouts: &[u32; 2],
                new_access: &[u64; 2],
                new_sem_vals: &[u64; 2],
            ) {
                if !self.unlocked {
                    self.unlocked = true;
                    unsafe {
                        vitrail_vk_frame_commit_and_unlock(
                            self.raw,
                            self.num_images,
                            new_layouts.as_ptr(),
                            new_access.as_ptr(),
                            new_sem_vals.as_ptr(),
                            1,
                        );
                    }
                }
            }
        }
        impl Drop for FrameLockGuard {
            fn drop(&mut self) {
                if !self.unlocked {
                    unsafe {
                        vitrail_vk_frame_commit_and_unlock(
                            self.raw,
                            self.num_images,
                            std::ptr::null(),
                            std::ptr::null(),
                            std::ptr::null(),
                            0,
                        );
                    }
                }
            }
        }
        let mut frame_guard = FrameLockGuard {
            raw: frame.raw,
            num_images: info.num_images,
            unlocked: false,
        };

        // Guard: verify queue family ownership compatibility (CONCURRENT or already on copy_family).
        let num_imgs = info.num_images.clamp(1, 2) as usize;
        for (i, &qf) in info.queue_family.iter().enumerate().take(num_imgs) {
            if qf != vk::QUEUE_FAMILY_IGNORED && qf != self.copy_family {
                bail!(
                    "AVVkFrame image {i} is exclusively owned by queue family {qf} (expected IGNORED or {})",
                    self.copy_family
                );
            }
        }

        let cw = (width / 2).max(1);
        let ch = (height / 2).max(1);
        let wgpu_layout = if wgpu_tracked_sampled {
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
        } else {
            vk::ImageLayout::TRANSFER_DST_OPTIMAL
        };

        unsafe {
            self.raw_device
                .reset_command_pool(engine.cmd_pool, vk::CommandPoolResetFlags::empty())
                .context("vkResetCommandPool")?;
            let begin = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.raw_device
                .begin_command_buffer(engine.cmd_buf, &begin)
                .context("vkBeginCommandBuffer")?;
        }

        // 1. Pre-copy barriers: AVVkFrame -> TRANSFER_SRC_OPTIMAL, dst planes -> TRANSFER_DST_OPTIMAL.
        let mut pre_barriers = Vec::with_capacity(num_imgs + 2);
        for i in 0..num_imgs {
            let src_img = vk::Image::from_raw(info.images[i]);
            let old_layout = vk::ImageLayout::from_raw(info.layouts[i] as i32);
            let src_access = vk::AccessFlags2::from_raw(info.access[i]);
            let src_stage = if src_access.is_empty() {
                vk::PipelineStageFlags2::TOP_OF_PIPE
            } else {
                vk::PipelineStageFlags2::ALL_COMMANDS
            };
            pre_barriers.push(
                vk::ImageMemoryBarrier2::default()
                    .src_stage_mask(src_stage)
                    .src_access_mask(src_access)
                    .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                    .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
                    .old_layout(old_layout)
                    .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(src_img)
                    .subresource_range(vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        base_mip_level: 0,
                        level_count: 1,
                        base_array_layer: 0,
                        layer_count: 1,
                    }),
            );
        }
        for dst_img in [dst_y_img, dst_uv_img] {
            pre_barriers.push(
                vk::ImageMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::NONE)
                    .src_access_mask(vk::AccessFlags2::NONE)
                    .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                    .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                    .old_layout(wgpu_layout)
                    .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(dst_img)
                    .subresource_range(vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        base_mip_level: 0,
                        level_count: 1,
                        base_array_layer: 0,
                        layer_count: 1,
                    }),
            );
        }

        let pre_dep = vk::DependencyInfo::default().image_memory_barriers(&pre_barriers);
        self.cmd_pipeline_barrier2(engine.cmd_buf, &pre_dep);

        // 2. Pure VRAM-to-VRAM plane copies.
        let src_y_img = vk::Image::from_raw(info.images[0]);
        let (src_uv_img, y_aspect, uv_aspect) = if info.is_multiplane != 0 {
            (
                src_y_img,
                vk::ImageAspectFlags::PLANE_0,
                vk::ImageAspectFlags::PLANE_1,
            )
        } else {
            (
                vk::Image::from_raw(info.images[1]),
                vk::ImageAspectFlags::COLOR,
                vk::ImageAspectFlags::COLOR,
            )
        };

        let copy_y = vk::ImageCopy {
            src_subresource: vk::ImageSubresourceLayers {
                aspect_mask: y_aspect,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            },
            src_offset: vk::Offset3D::default(),
            dst_subresource: vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            },
            dst_offset: vk::Offset3D::default(),
            extent: vk::Extent3D {
                width,
                height,
                depth: 1,
            },
        };
        let copy_uv = vk::ImageCopy {
            src_subresource: vk::ImageSubresourceLayers {
                aspect_mask: uv_aspect,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            },
            src_offset: vk::Offset3D::default(),
            dst_subresource: vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            },
            dst_offset: vk::Offset3D::default(),
            extent: vk::Extent3D {
                width: cw,
                height: ch,
                depth: 1,
            },
        };

        unsafe {
            self.raw_device.cmd_copy_image(
                engine.cmd_buf,
                src_y_img,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                dst_y_img,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[copy_y],
            );
            self.raw_device.cmd_copy_image(
                engine.cmd_buf,
                src_uv_img,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                dst_uv_img,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[copy_uv],
            );
        }

        // 3. Post-copy barrier: restore dst planes to the exact layout wgpu expects.
        if wgpu_layout != vk::ImageLayout::TRANSFER_DST_OPTIMAL {
            let post_barriers = [dst_y_img, dst_uv_img].map(|dst_img| {
                vk::ImageMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::COPY)
                    .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::NONE)
                    .dst_access_mask(vk::AccessFlags2::NONE)
                    .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                    .new_layout(wgpu_layout)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(dst_img)
                    .subresource_range(vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        base_mip_level: 0,
                        level_count: 1,
                        base_array_layer: 0,
                        layer_count: 1,
                    })
            });
            let post_dep = vk::DependencyInfo::default().image_memory_barriers(&post_barriers);
            self.cmd_pipeline_barrier2(engine.cmd_buf, &post_dep);
        }

        unsafe {
            self.raw_device
                .end_command_buffer(engine.cmd_buf)
                .context("vkEndCommandBuffer")?;
        }

        // 4. Submit waiting on FFmpeg's timeline semaphore(s) and signaling sem_value + 1.
        let mut wait_sems = Vec::with_capacity(num_imgs);
        let mut sig_sems = Vec::with_capacity(num_imgs);
        let mut new_layouts = [0u32; 2];
        let mut new_access = [0u64; 2];
        let mut new_sem_vals = [0u64; 2];

        for i in 0..num_imgs {
            let sem = vk::Semaphore::from_raw(info.sems[i]);
            let wait_val = info.sem_values[i];
            let sig_val = wait_val.wrapping_add(1);
            new_layouts[i] = vk::ImageLayout::TRANSFER_SRC_OPTIMAL.as_raw() as u32;
            new_access[i] = vk::AccessFlags2::TRANSFER_READ.as_raw();
            new_sem_vals[i] = sig_val;
            if sem != vk::Semaphore::null() {
                wait_sems.push(
                    vk::SemaphoreSubmitInfo::default()
                        .semaphore(sem)
                        .value(wait_val)
                        .stage_mask(vk::PipelineStageFlags2::COPY),
                );
                sig_sems.push(
                    vk::SemaphoreSubmitInfo::default()
                        .semaphore(sem)
                        .value(sig_val)
                        .stage_mask(vk::PipelineStageFlags2::COPY),
                );
            }
        }

        let cmd_info = [vk::CommandBufferSubmitInfo::default().command_buffer(engine.cmd_buf)];
        let submit_info = [vk::SubmitInfo2::default()
            .wait_semaphore_infos(&wait_sems)
            .command_buffer_infos(&cmd_info)
            .signal_semaphore_infos(&sig_sems)];

        unsafe {
            self.raw_device
                .reset_fences(&[engine.fence])
                .context("vkResetFences")?;
        }

        // Acquire the exact same queue lock FFmpeg uses for `copy_family`.
        self.queue_locks.lock(self.copy_family);
        let submit_res = self.queue_submit2(self.copy_queue, &submit_info, engine.fence);
        unsafe {
            self.queue_locks.unlock(self.copy_family);
        }
        submit_res.map_err(|err| anyhow::anyhow!("vkQueueSubmit2 for video plane copy: {err}"))?;

        // Update AVVkFrame state and release frame lock immediately after submission.
        frame_guard.commit_and_unlock(&new_layouts, &new_access, &new_sem_vals);

        // Wait for the ~0.1 ms GPU-to-GPU copy fence so wgpu's subsequent draw pass sees
        // coherent VRAM contents in `wgpu_layout` with zero cross-queue hazard.
        unsafe {
            self.raw_device
                .wait_for_fences(&[engine.fence], true, 2_000_000_000)
                .context("vkWaitForFences after video plane copy")?;
        }
        Ok(())
    }

    #[cfg(not(vitrail_vk_video_zerocopy))]
    #[allow(clippy::too_many_arguments)]
    pub fn copy_nv12_frame_to_planes(
        &self,
        _device: &wgpu::Device,
        _frame: &DecodedVkVideoFrame,
        _tex_y: &wgpu::Texture,
        _tex_uv: &wgpu::Texture,
        _width: u32,
        _height: u32,
        _wgpu_tracked_sampled: bool,
    ) -> Result<()> {
        bail!("compiled without Vulkan video zero-copy")
    }

    #[cfg(vitrail_vk_video_zerocopy)]
    fn cmd_pipeline_barrier2(&self, cmd: vk::CommandBuffer, dep: &vk::DependencyInfo<'_>) {
        unsafe {
            if self.device_api_version >= vk::API_VERSION_1_3 {
                self.raw_device.cmd_pipeline_barrier2(cmd, dep);
            } else if let Some(ext) = &self.sync2_ext {
                ext.cmd_pipeline_barrier2(cmd, dep);
            }
        }
    }

    #[cfg(vitrail_vk_video_zerocopy)]
    fn queue_submit2(
        &self,
        queue: vk::Queue,
        submits: &[vk::SubmitInfo2<'_>],
        fence: vk::Fence,
    ) -> ash::prelude::VkResult<()> {
        unsafe {
            if self.device_api_version >= vk::API_VERSION_1_3 {
                self.raw_device.queue_submit2(queue, submits, fence)
            } else if let Some(ext) = &self.sync2_ext {
                ext.queue_submit2(queue, submits, fence)
            } else {
                Err(vk::Result::ERROR_EXTENSION_NOT_PRESENT)
            }
        }
    }
}

/// Attempts to open a `wgpu::Device` on a Vulkan `wgpu::Adapter` with shared Vulkan Video
/// decode extensions & disjoint queue families so FFmpeg can decode directly onto `wgpu`'s
/// `VkDevice`. Returns `Ok(None)` when the adapter does not support Vulkan Video or lacks
/// disjoint queues, allowing the caller to fall back cleanly to `adapter.request_device(...)`.
#[cfg(vitrail_vk_video_zerocopy)]
pub fn try_open_shared_vulkan_video_device(
    adapter: &wgpu::Adapter,
    required_features: wgpu::Features,
    required_limits: &wgpu::Limits,
    memory_hints: &wgpu::MemoryHints,
) -> Result<Option<(wgpu::Device, wgpu::Queue, Arc<VulkanVideoBridge>)>> {
    let hal_adapter_guard = unsafe { adapter.as_hal::<wgpu_hal::api::Vulkan>() };
    let Some(hal_adapter) = hal_adapter_guard else {
        return Ok(None);
    };

    let shared_inst = hal_adapter.shared_instance();
    let raw_inst = shared_inst.raw_instance().clone();
    let raw_phys = hal_adapter.raw_physical_device();
    let get_proc_addr = shared_inst.entry().static_fn().get_instance_proc_addr;

    let phys_props = unsafe { raw_inst.get_physical_device_properties(raw_phys) };
    let device_api_version = phys_props.api_version;
    if device_api_version < vk::API_VERSION_1_2 {
        debug!("Vulkan physical device < 1.2; skipping shared Vulkan Video bridge");
        return Ok(None);
    }

    // Enumerate supported device extensions so we only enable what this GPU actually supports.
    let avail_exts = unsafe { raw_inst.enumerate_device_extension_properties(raw_phys) }
        .context("enumerating Vulkan device extensions")?;
    let supports_ext = |name: &CStr| -> bool {
        avail_exts.iter().any(|p| {
            let ext_cstr = unsafe { CStr::from_ptr(p.extension_name.as_ptr()) };
            ext_cstr == name
        })
    };

    let vk_video_queue_ext = c"VK_KHR_video_queue";
    let vk_video_decode_queue_ext = c"VK_KHR_video_decode_queue";
    if !supports_ext(vk_video_queue_ext) || !supports_ext(vk_video_decode_queue_ext) {
        debug!(
            "GPU does not expose VK_KHR_video_decode_queue; skipping shared Vulkan Video bridge"
        );
        return Ok(None);
    }

    // Query sync2, timeline semaphore, and ycbcr feature support.
    let mut avail_ycbcr = vk::PhysicalDeviceSamplerYcbcrConversionFeatures::default();
    let mut avail_timeline = vk::PhysicalDeviceTimelineSemaphoreFeatures::default();
    let mut avail_sync2 = vk::PhysicalDeviceSynchronization2Features::default();
    let mut avail_feats2 = vk::PhysicalDeviceFeatures2::default()
        .push_next(&mut avail_ycbcr)
        .push_next(&mut avail_timeline)
        .push_next(&mut avail_sync2);
    unsafe {
        raw_inst.get_physical_device_features2(raw_phys, &mut avail_feats2);
    }
    if avail_sync2.synchronization2 == vk::FALSE || avail_timeline.timeline_semaphore == vk::FALSE {
        debug!(
            "GPU lacks synchronization2 or timeline_semaphore; skipping shared Vulkan Video bridge"
        );
        return Ok(None);
    }

    // Query queue families including Vulkan Video codec operations.
    let qf_count = unsafe { raw_inst.get_physical_device_queue_family_properties2_len(raw_phys) };
    if qf_count < 2 {
        return Ok(None);
    }
    let mut video_props = vec![vk::QueueFamilyVideoPropertiesKHR::default(); qf_count];
    let qf_raw_props: Vec<vk::QueueFamilyProperties> = {
        let mut qf_props2: Vec<vk::QueueFamilyProperties2<'_>> = video_props
            .iter_mut()
            .map(|vp| vk::QueueFamilyProperties2::default().push_next(vp))
            .collect();
        unsafe {
            raw_inst.get_physical_device_queue_family_properties2(raw_phys, &mut qf_props2);
        }
        qf_props2
            .into_iter()
            .map(|qp2| qp2.queue_family_properties)
            .collect()
    };

    let wgpu_family: u32 = 0;
    let mut decode_family: Option<(u32, u32, u32)> = None;
    let mut copy_compute_family: Option<(u32, u32)> = None;
    let mut copy_transfer_family: Option<(u32, u32)> = None;

    for (idx, props) in qf_raw_props.iter().enumerate() {
        let qf_idx = idx as u32;
        if props.queue_count == 0 {
            continue;
        }
        let flags = props.queue_flags;
        let vcaps = video_props[idx].video_codec_operations.as_raw();
        if qf_idx != wgpu_family
            && flags.contains(vk::QueueFlags::VIDEO_DECODE_KHR)
            && decode_family.is_none()
        {
            decode_family = Some((qf_idx, flags.as_raw(), vcaps));
        }
        if qf_idx != wgpu_family
            && !flags.contains(vk::QueueFlags::VIDEO_DECODE_KHR)
            && !flags.contains(vk::QueueFlags::VIDEO_ENCODE_KHR)
        {
            if flags.contains(vk::QueueFlags::COMPUTE)
                && flags.contains(vk::QueueFlags::TRANSFER)
                && copy_compute_family.is_none()
            {
                copy_compute_family = Some((qf_idx, flags.as_raw()));
            } else if flags.contains(vk::QueueFlags::TRANSFER) && copy_transfer_family.is_none() {
                copy_transfer_family = Some((qf_idx, flags.as_raw()));
            }
        }
    }

    let Some((decode_family, decode_flags, decode_video_caps)) = decode_family else {
        debug!("no disjoint VIDEO_DECODE queue family found; skipping shared Vulkan Video bridge");
        return Ok(None);
    };
    let Some((copy_family, copy_flags)) = copy_compute_family.or(copy_transfer_family) else {
        debug!(
            "no disjoint COMPUTE/TRANSFER queue family found; skipping shared Vulkan Video bridge"
        );
        return Ok(None);
    };

    let extra_candidates: &[&'static CStr] = &[
        c"VK_KHR_video_queue",
        c"VK_KHR_video_decode_queue",
        c"VK_KHR_video_decode_h264",
        c"VK_KHR_video_decode_h265",
        c"VK_KHR_video_decode_av1",
        c"VK_KHR_video_decode_vp9",
        c"VK_KHR_video_maintenance1",
        c"VK_KHR_synchronization2",
        c"VK_KHR_sampler_ycbcr_conversion",
        c"VK_KHR_push_descriptor",
        c"VK_KHR_external_semaphore_fd",
        c"VK_EXT_image_drm_format_modifier",
    ];
    let extra_exts: Vec<&'static CStr> = extra_candidates
        .iter()
        .copied()
        .filter(|ext| supports_ext(ext))
        .collect();

    let has_ycbcr = avail_ycbcr.sampler_ycbcr_conversion == vk::TRUE;
    let mut sync2_enable =
        vk::PhysicalDeviceSynchronization2Features::default().synchronization2(true);
    let mut ycbcr_enable =
        vk::PhysicalDeviceSamplerYcbcrConversionFeatures::default().sampler_ycbcr_conversion(true);
    let copy_prio = [1.0f32];
    let decode_prio = [1.0f32];

    let open_res = unsafe {
        hal_adapter.open_with_callback(
            required_features,
            required_limits,
            memory_hints,
            Some(Box::new(|args| {
                for &ext in &extra_exts {
                    if !args.extensions.contains(&ext) {
                        args.extensions.push(ext);
                    }
                }
                args.queue_create_infos.push(
                    vk::DeviceQueueCreateInfo::default()
                        .queue_family_index(copy_family)
                        .queue_priorities(&copy_prio),
                );
                if decode_family != copy_family {
                    args.queue_create_infos.push(
                        vk::DeviceQueueCreateInfo::default()
                            .queue_family_index(decode_family)
                            .queue_priorities(&decode_prio),
                    );
                }
                *args.create_info = args.create_info.push_next(&mut sync2_enable);
                if has_ycbcr {
                    *args.create_info = args.create_info.push_next(&mut ycbcr_enable);
                }
            })),
        )
    };

    let open_device = match open_res {
        Ok(od) => od,
        Err(err) => {
            warn!(%err, "open_with_callback for shared Vulkan Video failed; falling back to standard device");
            return Ok(None);
        }
    };

    let raw_device = open_device.device.raw_device().clone();
    let enabled_dev_exts: Vec<CString> = open_device
        .device
        .enabled_device_extensions()
        .iter()
        .map(|s| CString::from(*s))
        .collect();
    let dev_ext_ptrs: Vec<*const c_char> = enabled_dev_exts.iter().map(|s| s.as_ptr()).collect();

    let enabled_inst_exts: Vec<CString> = shared_inst
        .extensions()
        .iter()
        .map(|s| CString::from(*s))
        .collect();
    let inst_ext_ptrs: Vec<*const c_char> = enabled_inst_exts.iter().map(|s| s.as_ptr()).collect();

    let copy_queue = unsafe { raw_device.get_device_queue(copy_family, 0) };
    let cmd_pool_info = vk::CommandPoolCreateInfo::default()
        .queue_family_index(copy_family)
        .flags(
            vk::CommandPoolCreateFlags::TRANSIENT
                | vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER,
        );
    let cmd_pool = unsafe { raw_device.create_command_pool(&cmd_pool_info, None) }
        .context("vkCreateCommandPool for video copy engine")?;
    let cmd_alloc = vk::CommandBufferAllocateInfo::default()
        .command_pool(cmd_pool)
        .level(vk::CommandBufferLevel::PRIMARY)
        .command_buffer_count(1);
    let cmd_buf = match unsafe { raw_device.allocate_command_buffers(&cmd_alloc) } {
        Ok(v) => v[0],
        Err(err) => {
            unsafe { raw_device.destroy_command_pool(cmd_pool, None) };
            return Err(anyhow::anyhow!("vkAllocateCommandBuffers: {err}"));
        }
    };
    let fence = match unsafe { raw_device.create_fence(&vk::FenceCreateInfo::default(), None) } {
        Ok(f) => f,
        Err(err) => {
            unsafe { raw_device.destroy_command_pool(cmd_pool, None) };
            return Err(anyhow::anyhow!("vkCreateFence: {err}"));
        }
    };

    let sync2_ext = if device_api_version < vk::API_VERSION_1_3 {
        Some(ash::khr::synchronization2::Device::new(
            &raw_inst,
            &raw_device,
        ))
    } else {
        None
    };

    // Release the hal adapter read lock BEFORE calling `create_device_from_hal`.
    drop(hal_adapter);

    let device_desc = wgpu::DeviceDescriptor {
        label: Some("vitrail-gpu-device"),
        required_features,
        required_limits: required_limits.clone(),
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        memory_hints: memory_hints.clone(),
        trace: wgpu::Trace::Off,
    };
    let (device, queue) = unsafe {
        adapter.create_device_from_hal::<wgpu_hal::api::Vulkan>(open_device, &device_desc)
    }
    .context("wrapping shared Vulkan Video device into wgpu::Device")?;

    info!(
        wgpu_family,
        copy_family,
        decode_family,
        decode_video_caps = format_args!("{decode_video_caps:#x}"),
        "initialized shared-VkDevice Vulkan Video zero-copy bridge"
    );

    let bridge = Arc::new(VulkanVideoBridge {
        raw_instance: raw_inst,
        raw_device,
        phys_dev: raw_phys,
        get_proc_addr,
        device_api_version,
        sync2_ext,
        wgpu_family,
        copy_family,
        copy_queue,
        copy_flags,
        decode_family,
        decode_flags,
        decode_video_caps,
        has_ycbcr,
        _inst_ext_strings: enabled_inst_exts,
        inst_ext_ptrs,
        _dev_ext_strings: enabled_dev_exts,
        dev_ext_ptrs,
        queue_locks: QueueLockTable::new(),
        copy_engine: Mutex::new(Some(VkCopyEngine {
            cmd_pool,
            cmd_buf,
            fence,
        })),
        alive: AtomicBool::new(true),
        active_hw_ctxs: AtomicUsize::new(0),
        drain_mu: Mutex::new(()),
        drain_cvar: Condvar::new(),
    });

    Ok(Some((device, queue, bridge)))
}

#[cfg(not(vitrail_vk_video_zerocopy))]
pub fn try_open_shared_vulkan_video_device(
    _adapter: &wgpu::Adapter,
    _required_features: wgpu::Features,
    _required_limits: &wgpu::Limits,
    _memory_hints: &wgpu::MemoryHints,
) -> Result<Option<(wgpu::Device, wgpu::Queue, Arc<VulkanVideoBridge>)>> {
    Ok(None)
}
