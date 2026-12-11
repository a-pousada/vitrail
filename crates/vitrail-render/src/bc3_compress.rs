//! GPU compute BC3 (DXT5) texture compressor with BLAKE3 disk cache & LRU eviction.
//!
//! Used exclusively for large (`>= 1024px`) color/albedo RGBA8 textures when the active GPU
//! supports `TEXTURE_COMPRESSION_BC`, cutting VRAM usage by 4x (4 B/px -> 1 B/px) while
//! preserving native 4K/8K detail and exact clamp-to-edge non-POT padding.

use anyhow::{Result, bail};
use bytemuck::{Pod, Zeroable};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tracing::{debug, warn};

const BC3_ENCODE_WGSL: &str = include_str!("shaders/bc3_encode.wgsl");
const BC3_CACHE_VERSION: &[u8] = b"vitrail-bc3-v1";
const BC3_CACHE_MAX_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB LRU cap
const BC3_BLOCK_BYTES: u32 = 16;

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct Bc3Params {
    src_w: u32,
    src_h: u32,
    blocks_x: u32,
    blocks_y: u32,
    row_stride_blocks: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

pub struct Bc3GpuEncoder {
    pipeline: wgpu::ComputePipeline,
    bgl: wgpu::BindGroupLayout,
}

impl Bc3GpuEncoder {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("vitrail-bc3-encode-shader"),
            source: wgpu::ShaderSource::Wgsl(BC3_ENCODE_WGSL.into()),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("vitrail-bc3-encode-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("vitrail-bc3-encode-layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("vitrail-bc3-encode-pipeline"),
            layout: Some(&layout),
            module: &shader,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        Self { pipeline, bgl }
    }

    /// Uploads `rgba` as a `Bc3RgbaUnorm` texture (dimensions padded up to a multiple of 4
    /// with clamp-to-edge padding). Uses `$XDG_CACHE_HOME/vitrail/bc3/<blake3>.bc3` on cache
    /// hit; otherwise runs the WGSL compute encoder on GPU, copies directly to the BC3 texture,
    /// and saves the compressed blocks to the bounded 512 MiB LRU disk cache.
    pub fn upload_rgba8_as_bc3(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &str,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(wgpu::Texture, u32, u32, usize)> {
        let w = width.max(1);
        let h = height.max(1);
        let needed_rgba = (w as usize) * (h as usize) * 4;
        if rgba.len() < needed_rgba {
            bail!(
                "BC3 encoder input truncated ({} < {needed_rgba})",
                rgba.len()
            );
        }
        let blocks_x = w.div_ceil(4).max(1);
        let blocks_y = h.div_ceil(4).max(1);
        let aligned_w = blocks_x * 4;
        let aligned_h = blocks_y * 4;
        let tight_bytes = (blocks_x as usize) * (blocks_y as usize) * (BC3_BLOCK_BYTES as usize);

        // Compute cache key from version + exact dimensions + RGBA payload.
        let cache_key = compute_bc3_cache_key(w, h, &rgba[..needed_rgba]);
        let cache_path = bc3_cache_dir().map(|d| d.join(format!("{cache_key}.bc3")));

        // Fast path: disk cache hit (0 compute work, direct BC3 upload).
        if let Some(ref path) = cache_path
            && let Ok(cached) = std::fs::read(path)
            && cached.len() == tight_bytes
        {
            touch_file_mtime(path);
            let tex = create_bc3_texture(device, label, aligned_w, aligned_h)?;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &cached,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(blocks_x * BC3_BLOCK_BYTES),
                    rows_per_image: Some(blocks_y),
                },
                wgpu::Extent3d {
                    width: aligned_w,
                    height: aligned_h,
                    depth_or_array_layers: 1,
                },
            );
            debug!(texture = %label, w, h, aligned_w, aligned_h, "BC3 disk cache hit");
            return Ok((tex, aligned_w, aligned_h, tight_bytes));
        }

        // Row stride in blocks must be a multiple of 16 so bytes_per_row is a multiple of 256
        // (`wgpu::COPY_BYTES_PER_ROW_ALIGNMENT`) for `copy_buffer_to_texture`.
        let row_stride_blocks = blocks_x.div_ceil(16) * 16;
        let row_stride_bytes = row_stride_blocks * BC3_BLOCK_BYTES;
        let padded_buf_bytes = (row_stride_bytes as u64) * (blocks_y as u64);

        let max_storage = device.limits().max_storage_buffer_binding_size;
        if padded_buf_bytes > max_storage {
            bail!(
                "BC3 output buffer ({padded_buf_bytes} bytes) exceeds device max_storage_buffer_binding_size ({max_storage})"
            );
        }

        // 1. Transient RGBA8 source texture (dropped right after compute completes).
        let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let src_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("vitrail-bc3-src-tmp"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        if let Some(err) = pollster::block_on(oom_scope.pop()) {
            bail!("GPU OOM creating BC3 transient source texture {label} ({w}x{h}): {err}");
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &src_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &rgba[..needed_rgba],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        let src_view = src_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let params = Bc3Params {
            src_w: w,
            src_h: h,
            blocks_x,
            blocks_y,
            row_stride_blocks,
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        };
        let params_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vitrail-bc3-params"),
            size: std::mem::size_of::<Bc3Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&params_buf, 0, bytemuck::bytes_of(&params));

        let out_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vitrail-bc3-out"),
            size: padded_buf_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        let readback_buf = cache_path.as_ref().map(|_| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("vitrail-bc3-readback"),
                size: padded_buf_bytes,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            })
        });

        let dst_tex = create_bc3_texture(device, label, aligned_w, aligned_h)?;

        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vitrail-bc3-bg"),
            layout: &self.bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: out_buf.as_entire_binding(),
                },
            ],
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("vitrail-bc3-encoder"),
        });
        {
            let mut cp = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("vitrail-bc3-pass"),
                timestamp_writes: None,
            });
            cp.set_pipeline(&self.pipeline);
            cp.set_bind_group(0, &bg, &[]);
            cp.dispatch_workgroups(blocks_x.div_ceil(8), blocks_y.div_ceil(8), 1);
        }
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: &out_buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_stride_bytes),
                    rows_per_image: Some(blocks_y),
                },
            },
            wgpu::TexelCopyTextureInfo {
                texture: &dst_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: aligned_w,
                height: aligned_h,
                depth_or_array_layers: 1,
            },
        );
        if let Some(ref rb) = readback_buf {
            encoder.copy_buffer_to_buffer(&out_buf, 0, rb, 0, padded_buf_bytes);
        }

        queue.submit(std::iter::once(encoder.finish()));

        // Persist compressed blocks to disk cache if readback was scheduled.
        if let (Some(rb), Some(path)) = (readback_buf, cache_path) {
            let slice = rb.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            if matches!(rx.recv(), Ok(Ok(())))
                && let Ok(mapped) = slice.get_mapped_range()
            {
                let tight_row = (blocks_x * BC3_BLOCK_BYTES) as usize;
                let stride = row_stride_bytes as usize;
                let mut packed = Vec::with_capacity(tight_bytes);
                if tight_row == stride {
                    packed.extend_from_slice(&mapped[..tight_bytes]);
                } else {
                    for row in 0..(blocks_y as usize) {
                        let start = row * stride;
                        packed.extend_from_slice(&mapped[start..start + tight_row]);
                    }
                }
                drop(mapped);
                rb.unmap();
                if let Err(err) = write_bc3_cache_entry(&path, &packed) {
                    warn!(path = %path.display(), %err, "failed persisting BC3 cache entry");
                }
            }
        } else {
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }

        // Transient src_tex, out_buf, params_buf drop here immediately so peak VRAM stays low.
        debug!(
            texture = %label,
            w,
            h,
            aligned_w,
            aligned_h,
            raw_mib = format_args!("{:.1}", needed_rgba as f64 / (1024.0 * 1024.0)),
            bc3_mib = format_args!("{:.1}", tight_bytes as f64 / (1024.0 * 1024.0)),
            "GPU-encoded RGBA8 albedo texture to BC3"
        );
        Ok((dst_tex, aligned_w, aligned_h, tight_bytes))
    }
}

fn create_bc3_texture(
    device: &wgpu::Device,
    label: &str,
    aligned_w: u32,
    aligned_h: u32,
) -> Result<wgpu::Texture> {
    let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: aligned_w,
            height: aligned_h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bc3RgbaUnorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    if let Some(err) = pollster::block_on(oom_scope.pop()) {
        bail!("GPU OOM creating BC3 texture {label} ({aligned_w}x{aligned_h}): {err}");
    }
    Ok(tex)
}

pub(crate) fn compute_bc3_cache_key(width: u32, height: u32, rgba: &[u8]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(BC3_CACHE_VERSION);
    hasher.update(&width.to_le_bytes());
    hasher.update(&height.to_le_bytes());
    hasher.update(rgba);
    hasher.finalize().to_hex().to_string()
}

fn bc3_cache_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("org", "vitrail", "vitrail").map(|d| d.cache_dir().join("bc3"))
}

fn touch_file_mtime(path: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = f.set_modified(SystemTime::now());
    }
}

fn write_bc3_cache_entry(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("bc3.tmp.{}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        prune_bc3_cache_lru_in_dir(dir, BC3_CACHE_MAX_BYTES);
    }
    Ok(())
}

/// Enforces the `max_bytes` LRU ceiling in `dir` by evicting oldest-mtime `.bc3` files first.
pub(crate) fn prune_bc3_cache_lru_in_dir(dir: &Path, max_bytes: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total: u64 = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("bc3") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let len = meta.len();
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        total = total.saturating_add(len);
        files.push((path, len, mtime));
    }
    if total <= max_bytes {
        return;
    }
    files.sort_by_key(|(_, _, mtime)| *mtime);
    for (path, len, _) in files {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

/// Returns `true` if a texture path is likely a non-color data map (flowmask, normal map,
/// opacity mask, LUT, noise) that must stay uncompressed to preserve shader precision.
pub(crate) fn is_data_texture_path(vpath: &str) -> bool {
    let low = vpath.to_ascii_lowercase();
    low.contains("flow")
        || low.contains("normal")
        || low.contains("mask")
        || low.contains("lut")
        || low.contains("noise")
        || low.contains("depth")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_texture_filter_protects_flow_and_mask_paths() {
        assert!(is_data_texture_path("materials/water_flowmask.tex"));
        assert!(is_data_texture_path("materials/hair_normal_map.tex"));
        assert!(is_data_texture_path("masks/opacity_mask.tex"));
        assert!(!is_data_texture_path("materials/W1.tex"));
        assert!(!is_data_texture_path("materials/FONDO 1.tex"));
    }

    #[test]
    fn lru_pruner_evicts_oldest_files_to_stay_under_cap() {
        let dir = std::env::temp_dir().join(format!("vitrail-bc3-lru-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let p1 = dir.join("old.bc3");
        let p2 = dir.join("mid.bc3");
        let p3 = dir.join("new.bc3");
        std::fs::write(&p1, vec![1u8; 100]).unwrap();
        std::fs::write(&p2, vec![2u8; 100]).unwrap();
        std::fs::write(&p3, vec![3u8; 100]).unwrap();

        let now = SystemTime::now();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&p1)
            .unwrap()
            .set_modified(now - std::time::Duration::from_secs(300))
            .unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&p2)
            .unwrap()
            .set_modified(now - std::time::Duration::from_secs(100))
            .unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&p3)
            .unwrap()
            .set_modified(now)
            .unwrap();

        prune_bc3_cache_lru_in_dir(&dir, 200);
        assert!(!p1.exists(), "oldest file should be evicted");
        assert!(p2.exists(), "middle file should remain");
        assert!(p3.exists(), "newest file should remain");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
