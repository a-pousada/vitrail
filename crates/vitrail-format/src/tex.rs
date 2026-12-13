use std::path::Path;
use thiserror::Error;

pub const MAX_TEX_MIP_BYTES: usize = 384 * 1024 * 1024;
pub const MAX_TEX_TOTAL_BYTES: usize = 512 * 1024 * 1024;
pub const MAX_TEX_IMAGES: usize = 64;
pub const MAX_TEX_MIPMAPS: usize = 32;

#[derive(Debug, Error)]
pub enum TexError {
    #[error("unexpected EOF while parsing TEX file")]
    UnexpectedEof,
    #[error("invalid TEX header magic '{0}'")]
    InvalidMagic(String),
    #[error("unsupported TEX pixel format id {0}")]
    UnsupportedFormat(u32),
    #[error("LZ4 decompressed size {0} exceeds safety cap {MAX_TEX_MIP_BYTES}")]
    DecompressedTooLarge(usize),
    #[error("cumulative TEX payload size {0} exceeds safety cap {MAX_TEX_TOTAL_BYTES}")]
    TotalPayloadTooLarge(usize),
    #[error("LZ4 decompression failed: {0}")]
    Lz4(String),
    #[error("TEX contained no usable image payload")]
    EmptyPayload,
    #[error("embedded image decode failed: {0}")]
    ImageDecode(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TexFormat {
    Rgba8888,
    Dxt5,
    Dxt3,
    Dxt1,
    Rg88,
    R8,
    Rgba16F,
    R16F,
    Bc7,
    Bc6H,
}

impl TexFormat {
    pub fn from_u32(raw: u32) -> Result<Self, TexError> {
        match raw {
            0 => Ok(Self::Rgba8888),
            4 => Ok(Self::Dxt5),
            6 => Ok(Self::Dxt3),
            7 => Ok(Self::Dxt1),
            8 => Ok(Self::Rg88),
            9 => Ok(Self::R8),
            10 => Ok(Self::Rgba16F),
            11 => Ok(Self::R16F),
            12 => Ok(Self::Bc7),
            13 => Ok(Self::Bc6H),
            other => Err(TexError::UnsupportedFormat(other)),
        }
    }

    pub fn is_block_compressed(self) -> bool {
        matches!(
            self,
            Self::Dxt1 | Self::Dxt3 | Self::Dxt5 | Self::Bc7 | Self::Bc6H
        )
    }

    pub fn block_size_bytes(self) -> Option<usize> {
        match self {
            Self::Dxt1 => Some(8),
            Self::Dxt3 | Self::Dxt5 | Self::Bc7 | Self::Bc6H => Some(16),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TexFlags(pub u32);

impl TexFlags {
    pub fn no_interpolation(self) -> bool {
        (self.0 & (1 << 0)) != 0
    }

    pub fn clamp_uvs(self) -> bool {
        (self.0 & (1 << 1)) != 0
    }

    pub fn is_gif(self) -> bool {
        (self.0 & (1 << 2)) != 0
    }

    pub fn is_video_texture(self) -> bool {
        (self.0 & (1 << 5)) != 0
    }
}

#[derive(Debug, Clone)]
pub struct TexMipmap {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct TexSpriteFrame {
    pub image_id: u32,
    pub frame_time: f32,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone)]
pub enum TexPayload {
    GpuMipmaps {
        format: TexFormat,
        mipmaps: Vec<TexMipmap>,
    },
    /// Standard FreeImage-embedded raster container (PNG, JPEG, BMP, WebP, etc.).
    EmbeddedImage(Vec<u8>),
    /// Embedded ISO BMFF MP4 video stream (`TEXB0004` video texture).
    EmbeddedMp4(Vec<u8>),
}

#[derive(Debug, Clone)]
pub struct TexHeaderMeta {
    pub format: TexFormat,
    pub flags: TexFlags,
    pub texture_width: u32,
    pub texture_height: u32,
    pub image_width: u32,
    pub image_height: u32,
    pub is_video_mp4: bool,
    pub spritesheet_frames: Vec<TexSpriteFrame>,
}

#[derive(Debug, Clone)]
pub struct TexImage {
    pub format: TexFormat,
    pub flags: TexFlags,
    pub texture_width: u32,
    pub texture_height: u32,
    pub image_width: u32,
    pub image_height: u32,
    /// Actual pixel dimensions of the top (`mip 0`) image in the `.tex` payload before any
    /// `max_dim` leading-mip skipping. Used to compute exact UV ratios without assuming the
    /// `.tex` header's `texture_width`/`texture_height` POT field matches non-POT payloads.
    pub mip0_width: u32,
    pub mip0_height: u32,
    pub payload: TexPayload,
    pub extra_images: Vec<TexPayload>,
    pub spritesheet_frames: Vec<TexSpriteFrame>,
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn read_magic9(&mut self) -> Result<[u8; 8], TexError> {
        let end = self.pos.checked_add(9).ok_or(TexError::UnexpectedEof)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(TexError::UnexpectedEof)?;
        self.pos = end;
        if slice[8] != 0 {
            return Err(TexError::InvalidMagic(
                String::from_utf8_lossy(slice).into_owned(),
            ));
        }
        let mut out = [0u8; 8];
        out.copy_from_slice(&slice[0..8]);
        Ok(out)
    }

    fn read_u32(&mut self) -> Result<u32, TexError> {
        let end = self.pos.checked_add(4).ok_or(TexError::UnexpectedEof)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(TexError::UnexpectedEof)?;
        self.pos = end;
        Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    fn read_i32(&mut self) -> Result<i32, TexError> {
        Ok(self.read_u32()? as i32)
    }

    fn read_f32(&mut self) -> Result<f32, TexError> {
        Ok(f32::from_bits(self.read_u32()?))
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], TexError> {
        let end = self.pos.checked_add(len).ok_or(TexError::UnexpectedEof)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(TexError::UnexpectedEof)?;
        self.pos = end;
        Ok(slice)
    }
}

fn parse_magic_version(magic: [u8; 8], prefix: &[u8; 4]) -> Result<u32, TexError> {
    if &magic[0..4] != prefix {
        return Err(TexError::InvalidMagic(
            String::from_utf8_lossy(&magic).into_owned(),
        ));
    }
    let digits = std::str::from_utf8(&magic[4..8])
        .map_err(|_| TexError::InvalidMagic(String::from_utf8_lossy(&magic).into_owned()))?;
    digits
        .parse::<u32>()
        .map_err(|_| TexError::InvalidMagic(String::from_utf8_lossy(&magic).into_owned()))
}

fn looks_like_mp4(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[4..8] == b"ftyp"
}

struct RawMipEntry<'a> {
    width: u32,
    height: u32,
    is_lz4: bool,
    decompressed_size: usize,
    raw: &'a [u8],
}

fn decode_raw_mip(
    entry: &RawMipEntry<'_>,
    total_payload_bytes: &mut usize,
) -> Result<TexMipmap, TexError> {
    let declared_bytes = if entry.is_lz4 {
        entry.decompressed_size
    } else {
        entry.raw.len()
    };
    if entry.is_lz4 && entry.decompressed_size > MAX_TEX_MIP_BYTES {
        return Err(TexError::DecompressedTooLarge(entry.decompressed_size));
    }
    let next_total = total_payload_bytes
        .checked_add(declared_bytes)
        .ok_or(TexError::TotalPayloadTooLarge(usize::MAX))?;
    if next_total > MAX_TEX_TOTAL_BYTES {
        return Err(TexError::TotalPayloadTooLarge(next_total));
    }
    *total_payload_bytes = next_total;

    let data = if entry.is_lz4 {
        lz4_flex::block::decompress(entry.raw, entry.decompressed_size)
            .map_err(|e| TexError::Lz4(e.to_string()))?
    } else {
        entry.raw.to_vec()
    };
    Ok(TexMipmap {
        width: entry.width,
        height: entry.height,
        data,
    })
}

#[allow(clippy::too_many_arguments)]
fn decode_image_payload_with_limits(
    entries: &[RawMipEntry<'_>],
    format: TexFormat,
    flags: TexFlags,
    free_image_format: i32,
    is_video_mp4: bool,
    max_dim: u32,
    load_mip_chain: bool,
    total_payload_bytes: &mut usize,
) -> Result<TexPayload, TexError> {
    let Some(first_entry) = entries.first() else {
        return Err(TexError::EmptyPayload);
    };
    let is_embedded_mp4_hint = is_video_mp4
        || flags.is_video_texture()
        || free_image_format == 35
        || (!first_entry.is_lz4 && looks_like_mp4(first_entry.raw));

    if is_embedded_mp4_hint {
        let top_mip = decode_raw_mip(first_entry, total_payload_bytes)?;
        return Ok(TexPayload::EmbeddedMp4(top_mip.data));
    }
    if free_image_format >= 0 {
        let top_mip = decode_raw_mip(first_entry, total_payload_bytes)?;
        return if looks_like_mp4(&top_mip.data) {
            Ok(TexPayload::EmbeddedMp4(top_mip.data))
        } else {
            Ok(TexPayload::EmbeddedImage(top_mip.data))
        };
    }

    let mip0_w = first_entry.width;
    let mip0_h = first_entry.height;
    let mut start_lvl = 0usize;
    if max_dim < u32::MAX && entries.len() > 1 {
        while start_lvl + 1 < entries.len() {
            let cur = &entries[start_lvl];
            if cur.width.max(cur.height) <= max_dim {
                break;
            }
            let next_lvl = start_lvl + 1;
            let next = &entries[next_lvl];
            let expected_w = (mip0_w >> next_lvl).max(1);
            let expected_h = (mip0_h >> next_lvl).max(1);
            if next.width != expected_w || next.height != expected_h {
                break;
            }
            if format.is_block_compressed()
                && (next.width < 4
                    || next.height < 4
                    || !next.width.is_multiple_of(4)
                    || !next.height.is_multiple_of(4))
            {
                break;
            }
            start_lvl = next_lvl;
        }
    }

    let end_lvl = if load_mip_chain {
        entries.len()
    } else {
        (start_lvl + 1).min(entries.len())
    };
    let mut mips = Vec::with_capacity(end_lvl - start_lvl);
    for entry in &entries[start_lvl..end_lvl] {
        mips.push(decode_raw_mip(entry, total_payload_bytes)?);
    }
    if start_lvl == 0 && mips.first().is_some_and(|m| looks_like_mp4(&m.data)) {
        Ok(TexPayload::EmbeddedMp4(mips.swap_remove(0).data))
    } else {
        Ok(TexPayload::GpuMipmaps {
            format,
            mipmaps: mips,
        })
    }
}

fn parse_texs_frames(r: &mut Reader<'_>, flags: TexFlags) -> Vec<TexSpriteFrame> {
    let mut spritesheet_frames = Vec::new();
    if flags.is_gif()
        && r.remaining() >= 13
        && let Ok(texs) = r.read_magic9()
        && let Ok(texs_ver) = parse_magic_version(texs, b"TEXS")
        && let Ok(frame_count) = r.read_u32()
    {
        if texs_ver >= 3 {
            let _sheet_w = r.read_u32().ok();
            let _sheet_h = r.read_u32().ok();
        }
        for _ in 0..(frame_count as usize).min(4096) {
            let Ok(image_id) = r.read_u32() else { break };
            let Ok(frame_time) = r.read_f32() else { break };
            let Ok(x) = r.read_f32() else { break };
            let Ok(y) = r.read_f32() else { break };
            // TEXS stores 2D basis vectors: x_axis = (wx, wy), y_axis = (hx, hy).
            // For upright frames wy == 0 and hx == 0, so width = wx and height = hy.
            // For 90-degree rotated frames wx == 0 and hy == 0, so width = hx and height = wy.
            let Ok(wx) = r.read_f32() else { break };
            let Ok(wy) = r.read_f32() else { break };
            let Ok(hx) = r.read_f32() else { break };
            let Ok(hy) = r.read_f32() else { break };
            let width = if wx.abs() > 1e-3 { wx } else { hx };
            let height = if hy.abs() > 1e-3 { hy } else { wy };
            spritesheet_frames.push(TexSpriteFrame {
                image_id,
                frame_time,
                x,
                y,
                width,
                height,
            });
        }
    }
    spritesheet_frames
}

impl TexImage {
    /// Parses only the TEX headers and optional trailing `TEXS` spritesheet metadata
    /// without decompressing any LZ4 mipmap payloads or allocating pixel buffers.
    pub fn parse_header_meta(bytes: &[u8]) -> Result<TexHeaderMeta, TexError> {
        let mut r = Reader::new(bytes);

        let texv = r.read_magic9()?;
        let _texv_ver = parse_magic_version(texv, b"TEXV")?;

        let texi = r.read_magic9()?;
        let _texi_ver = parse_magic_version(texi, b"TEXI")?;

        let format = TexFormat::from_u32(r.read_u32()?)?;
        let flags = TexFlags(r.read_u32()?);
        let texture_width = r.read_u32()?.max(1);
        let texture_height = r.read_u32()?.max(1);
        let image_width = r.read_u32()?.max(1);
        let image_height = r.read_u32()?.max(1);
        let _unk_int0 = r.read_u32()?;

        let texb = r.read_magic9()?;
        let texb_ver = parse_magic_version(texb, b"TEXB")?;

        let image_count = (r.read_u32()? as usize).min(MAX_TEX_IMAGES);
        let free_image_format = if texb_ver >= 3 { r.read_i32()? } else { -1 };
        let mut is_video_mp4 = if texb_ver >= 4 {
            r.read_u32()? != 0
        } else {
            false
        };
        if flags.is_video_texture() || free_image_format == 35 {
            is_video_mp4 = true;
        }

        let mut saw_first_mip = false;
        for img_idx in 0..image_count {
            let mip_count = (r.read_u32()? as usize).min(MAX_TEX_MIPMAPS);
            for mip_idx in 0..mip_count {
                let _width = r.read_u32()?;
                let _height = r.read_u32()?;
                let (is_lz4, raw_size) = if texb_ver >= 2 {
                    let lz4 = r.read_u32()? != 0;
                    let _dec = r.read_u32()?;
                    let sz = r.read_u32()? as usize;
                    (lz4, sz)
                } else {
                    let sz = r.read_u32()? as usize;
                    (false, sz)
                };
                let raw = r.read_slice(raw_size)?;
                if img_idx == 0 && mip_idx == 0 {
                    saw_first_mip = true;
                    if !is_lz4 && looks_like_mp4(raw) {
                        is_video_mp4 = true;
                    }
                }
            }
        }
        if !saw_first_mip {
            return Err(TexError::EmptyPayload);
        }

        let spritesheet_frames = parse_texs_frames(&mut r, flags);
        Ok(TexHeaderMeta {
            format,
            flags,
            texture_width,
            texture_height,
            image_width,
            image_height,
            is_video_mp4,
            spritesheet_frames,
        })
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, TexError> {
        Self::from_bytes_with_limits(bytes, u32::MAX, true)
    }

    /// Parses a TEX payload while respecting a maximum mip dimension (`max_dim`) and
    /// whether the full mipmap chain should be decompressed (`load_mip_chain`).
    ///
    /// When a `GpuMipmaps` texture ships precomputed mip levels larger than `max_dim`,
    /// leading oversized mips are skipped *before* LZ4 decompression so neither RAM nor
    /// CPU time is spent on discarded levels. `texture_width`/`texture_height` and
    /// `image_width`/`image_height` remain the original logical `mip0` header dimensions
    /// so spritesheet UVs and quad sizing stay intact.
    pub fn from_bytes_with_limits(
        bytes: &[u8],
        max_dim: u32,
        load_mip_chain: bool,
    ) -> Result<Self, TexError> {
        let mut r = Reader::new(bytes);

        let texv = r.read_magic9()?;
        let _texv_ver = parse_magic_version(texv, b"TEXV")?;

        let texi = r.read_magic9()?;
        let _texi_ver = parse_magic_version(texi, b"TEXI")?;

        let format = TexFormat::from_u32(r.read_u32()?)?;
        let flags = TexFlags(r.read_u32()?);
        let texture_width = r.read_u32()?.max(1);
        let texture_height = r.read_u32()?.max(1);
        let image_width = r.read_u32()?.max(1);
        let image_height = r.read_u32()?.max(1);
        let _unk_int0 = r.read_u32()?;

        let texb = r.read_magic9()?;
        let texb_ver = parse_magic_version(texb, b"TEXB")?;

        let image_count = (r.read_u32()? as usize).min(MAX_TEX_IMAGES);
        let free_image_format = if texb_ver >= 3 { r.read_i32()? } else { -1 };
        let is_video_mp4 = if texb_ver >= 4 {
            r.read_u32()? != 0
        } else {
            false
        };

        let mut all_image_entries: Vec<Vec<RawMipEntry<'_>>> =
            Vec::with_capacity(image_count.min(r.remaining() / 4));
        for _ in 0..image_count {
            let mip_count = (r.read_u32()? as usize).min(MAX_TEX_MIPMAPS);
            let mut entries = Vec::with_capacity(mip_count.min(r.remaining() / 12));
            for _ in 0..mip_count {
                let width = r.read_u32()?.max(1);
                let height = r.read_u32()?.max(1);
                let (is_lz4, decompressed_size, raw_size) = if texb_ver >= 2 {
                    let lz4 = r.read_u32()? != 0;
                    let dec = r.read_u32()? as usize;
                    let sz = r.read_u32()? as usize;
                    (lz4, dec, sz)
                } else {
                    let sz = r.read_u32()? as usize;
                    (false, sz, sz)
                };

                let raw = r.read_slice(raw_size)?;
                entries.push(RawMipEntry {
                    width,
                    height,
                    is_lz4,
                    decompressed_size,
                    raw,
                });
            }
            all_image_entries.push(entries);
        }

        let spritesheet_frames = parse_texs_frames(&mut r, flags);

        let mut img_iter = all_image_entries.into_iter();
        let first_image_entries = img_iter.next().ok_or(TexError::EmptyPayload)?;
        let Some(first_entry) = first_image_entries.first() else {
            return Err(TexError::EmptyPayload);
        };
        let mip0_width = first_entry.width.max(1);
        let mip0_height = first_entry.height.max(1);

        let mut total_payload_bytes: usize = 0;
        let payload = decode_image_payload_with_limits(
            &first_image_entries,
            format,
            flags,
            free_image_format,
            is_video_mp4,
            max_dim,
            load_mip_chain,
            &mut total_payload_bytes,
        )?;
        let mut extra_images = Vec::new();
        for entries in img_iter {
            match decode_image_payload_with_limits(
                &entries,
                format,
                flags,
                free_image_format,
                is_video_mp4,
                max_dim,
                load_mip_chain,
                &mut total_payload_bytes,
            ) {
                Ok(extra) => extra_images.push(extra),
                Err(
                    err @ (TexError::TotalPayloadTooLarge(_) | TexError::DecompressedTooLarge(_)),
                ) => {
                    return Err(err);
                }
                Err(_) => {}
            }
        }

        Ok(Self {
            format,
            flags,
            texture_width,
            texture_height,
            image_width,
            image_height,
            mip0_width,
            mip0_height,
            payload,
            extra_images,
            spritesheet_frames,
        })
    }

    pub fn from_file(path: &Path) -> Result<Self, anyhow::Error> {
        let bytes = std::fs::read(path)?;
        Ok(Self::from_bytes(&bytes)?)
    }

    /// Decodes an embedded raster image (PNG/JPEG/BMP/WebP) to RGBA8 pixels.
    pub fn decode_embedded_rgba8(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), TexError> {
        let img = image::load_from_memory(bytes)
            .map_err(|e| TexError::ImageDecode(e.to_string()))?
            .to_rgba8();
        let (w, h) = img.dimensions();
        Ok((w, h, img.into_raw()))
    }
}

fn expand_rgb565(c: u16) -> [u8; 3] {
    let r = (((c >> 11) & 0x1F) * 255 / 31) as u8;
    let g = (((c >> 5) & 0x3F) * 255 / 63) as u8;
    let b = ((c & 0x1F) * 255 / 31) as u8;
    [r, g, b]
}

/// Clean-room software fallback decoder for DXT1/DXT3/DXT5 (BC1/BC2/BC3) to RGBA8
/// used ONLY when the active GPU adapter does not expose `TEXTURE_COMPRESSION_BC`.
pub fn decode_bc_to_rgba8(format: TexFormat, width: u32, height: u32, src: &[u8]) -> Vec<u8> {
    let w = width.max(1) as usize;
    let h = height.max(1) as usize;
    let mut out = vec![0u8; w * h * 4];
    if matches!(format, TexFormat::Bc7 | TexFormat::Bc6H) {
        // Software fallback neutral mid-gray when hardware BC compression is absent.
        for px in out.as_chunks_mut::<4>().0 {
            *px = [128, 128, 128, 255];
        }
        return out;
    }
    let bw = w.div_ceil(4);
    let bh = h.div_ceil(4);
    let block_bytes = format.block_size_bytes().unwrap_or(16);

    for by in 0..bh {
        for bx in 0..bw {
            let block_off = (by * bw + bx) * block_bytes;
            if block_off + block_bytes > src.len() {
                continue;
            }
            let block = &src[block_off..block_off + block_bytes];

            let (alpha_vals, color_block) = match format {
                TexFormat::Dxt1 => ([255u8; 16], block),
                TexFormat::Dxt3 => {
                    let mut alphas = [255u8; 16];
                    for i in 0..8 {
                        let byte = block[i];
                        alphas[i * 2] = (byte & 0x0F) * 17;
                        alphas[i * 2 + 1] = ((byte >> 4) & 0x0F) * 17;
                    }
                    (alphas, &block[8..16])
                }
                TexFormat::Dxt5 => {
                    let a0 = block[0] as u16;
                    let a1 = block[1] as u16;
                    let mut pal = [0u8; 8];
                    pal[0] = a0 as u8;
                    pal[1] = a1 as u8;
                    if a0 > a1 {
                        for k in 1..=6 {
                            pal[k + 1] = (((7 - k as u16) * a0 + (k as u16) * a1) / 7) as u8;
                        }
                    } else {
                        for k in 1..=4 {
                            pal[k + 1] = (((5 - k as u16) * a0 + (k as u16) * a1) / 5) as u8;
                        }
                        pal[6] = 0;
                        pal[7] = 255;
                    }
                    let mut bits = 0u64;
                    for i in 0..6 {
                        bits |= (block[2 + i] as u64) << (i * 8);
                    }
                    let mut alphas = [255u8; 16];
                    for (i, slot) in alphas.iter_mut().enumerate() {
                        let idx = ((bits >> (i * 3)) & 0x07) as usize;
                        *slot = pal[idx];
                    }
                    (alphas, &block[8..16])
                }
                _ => ([255u8; 16], block),
            };

            let c0_raw = u16::from_le_bytes([color_block[0], color_block[1]]);
            let c1_raw = u16::from_le_bytes([color_block[2], color_block[3]]);
            let c0 = expand_rgb565(c0_raw);
            let c1 = expand_rgb565(c1_raw);
            let mut cpal = [[0u8; 4]; 4];
            cpal[0] = [c0[0], c0[1], c0[2], 255];
            cpal[1] = [c1[0], c1[1], c1[2], 255];
            if format != TexFormat::Dxt1 || c0_raw > c1_raw {
                cpal[2] = [
                    ((2 * c0[0] as u16 + c1[0] as u16) / 3) as u8,
                    ((2 * c0[1] as u16 + c1[1] as u16) / 3) as u8,
                    ((2 * c0[2] as u16 + c1[2] as u16) / 3) as u8,
                    255,
                ];
                cpal[3] = [
                    ((c0[0] as u16 + 2 * c1[0] as u16) / 3) as u8,
                    ((c0[1] as u16 + 2 * c1[1] as u16) / 3) as u8,
                    ((c0[2] as u16 + 2 * c1[2] as u16) / 3) as u8,
                    255,
                ];
            } else {
                cpal[2] = [
                    ((c0[0] as u16 + c1[0] as u16) / 2) as u8,
                    ((c0[1] as u16 + c1[1] as u16) / 2) as u8,
                    ((c0[2] as u16 + c1[2] as u16) / 2) as u8,
                    255,
                ];
                cpal[3] = [0, 0, 0, 0];
            }

            let indices = u32::from_le_bytes([
                color_block[4],
                color_block[5],
                color_block[6],
                color_block[7],
            ]);

            for py in 0..4 {
                let y = by * 4 + py;
                if y >= h {
                    continue;
                }
                for px in 0..4 {
                    let x = bx * 4 + px;
                    if x >= w {
                        continue;
                    }
                    let pix = py * 4 + px;
                    let ci = ((indices >> (pix * 2)) & 0x03) as usize;
                    let mut rgba = cpal[ci];
                    if format != TexFormat::Dxt1 {
                        rgba[3] = alpha_vals[pix];
                    }
                    let dst = (y * w + x) * 4;
                    out[dst..dst + 4].copy_from_slice(&rgba);
                }
            }
        }
    }

    out
}

/// Clean-room synthetic TEXB0004 builder for AGPL-3.0 unit tests.
#[allow(clippy::too_many_arguments)]
pub fn build_synthetic_texb0004(
    format: u32,
    flags: u32,
    width: u32,
    height: u32,
    free_image_format: i32,
    is_mp4: bool,
    lz4_compress: bool,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"TEXV0005\0");
    out.extend_from_slice(b"TEXI0001\0");
    out.extend_from_slice(&format.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&0xFF00_0000u32.to_le_bytes());

    out.extend_from_slice(b"TEXB0004\0");
    out.extend_from_slice(&1u32.to_le_bytes()); // image_count
    out.extend_from_slice(&free_image_format.to_le_bytes());
    out.extend_from_slice(&u32::from(is_mp4).to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // mipmap_count
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());

    if lz4_compress {
        let comp = lz4_flex::block::compress(payload);
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        out.extend_from_slice(&comp);
    } else {
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_lz4_dxt5_and_mp4_texb0004() {
        let dxt5_block = vec![0xFFu8; 16];
        let raw_tex = build_synthetic_texb0004(4, 2, 4, 4, -1, false, true, &dxt5_block);
        let parsed = TexImage::from_bytes(&raw_tex).expect("valid tex");
        assert_eq!(parsed.format, TexFormat::Dxt5);
        assert!(parsed.flags.clamp_uvs());
        match &parsed.payload {
            TexPayload::GpuMipmaps { format, mipmaps } => {
                assert_eq!(*format, TexFormat::Dxt5);
                assert_eq!(mipmaps[0].data, dxt5_block);
            }
            other => panic!("expected GpuMipmaps, got {other:?}"),
        }

        let rgba = decode_bc_to_rgba8(TexFormat::Dxt5, 4, 4, &dxt5_block);
        assert_eq!(rgba.len(), 64);

        let fake_mp4 = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00";
        let mp4_tex = build_synthetic_texb0004(0, 0x20, 16, 16, 35, true, false, fake_mp4);
        let parsed_mp4 = TexImage::from_bytes(&mp4_tex).expect("valid mp4 tex");
        assert!(matches!(parsed_mp4.payload, TexPayload::EmbeddedMp4(_)));
    }

    #[test]
    fn rejects_invalid_magic_and_truncated_tex() {
        assert!(matches!(
            TexImage::from_bytes(b"NOTATEX!"),
            Err(TexError::UnexpectedEof)
        ));
        assert!(matches!(
            TexImage::from_bytes(b"BADM0001\0TEXI0001\0"),
            Err(TexError::InvalidMagic(_))
        ));
    }

    #[test]
    fn parses_r16f_bc7_bc6h_and_multi_image_texs() {
        for (id, expected) in [
            (11u32, TexFormat::R16F),
            (12u32, TexFormat::Bc7),
            (13u32, TexFormat::Bc6H),
        ] {
            let block = vec![0u8; 16];
            let raw = build_synthetic_texb0004(id, 0, 4, 4, -1, false, false, &block);
            let parsed = TexImage::from_bytes(&raw).expect("parse extended TexFormat");
            assert_eq!(parsed.format, expected);
        }

        // Synthetic 2-image TEXB0004 + TEXS0003 spritesheet
        let mut raw = Vec::new();
        raw.extend_from_slice(b"TEXV0005\0");
        raw.extend_from_slice(b"TEXI0001\0");
        raw.extend_from_slice(&0u32.to_le_bytes()); // RGBA8888
        raw.extend_from_slice(&4u32.to_le_bytes()); // IsGif flag
        raw.extend_from_slice(&4u32.to_le_bytes());
        raw.extend_from_slice(&4u32.to_le_bytes());
        raw.extend_from_slice(&4u32.to_le_bytes());
        raw.extend_from_slice(&4u32.to_le_bytes());
        raw.extend_from_slice(&0xFF00_0000u32.to_le_bytes());

        raw.extend_from_slice(b"TEXB0004\0");
        raw.extend_from_slice(&2u32.to_le_bytes()); // image_count = 2
        raw.extend_from_slice(&(-1i32).to_le_bytes());
        raw.extend_from_slice(&0u32.to_le_bytes()); // is_video_mp4 = 0
        for px_byte in [0xAAu8, 0x55u8] {
            raw.extend_from_slice(&1u32.to_le_bytes()); // mip_count
            raw.extend_from_slice(&4u32.to_le_bytes());
            raw.extend_from_slice(&4u32.to_le_bytes());
            let pixels = vec![px_byte; 64];
            raw.extend_from_slice(&0u32.to_le_bytes()); // is_lz4 = 0
            raw.extend_from_slice(&(pixels.len() as u32).to_le_bytes());
            raw.extend_from_slice(&(pixels.len() as u32).to_le_bytes());
            raw.extend_from_slice(&pixels);
        }

        raw.extend_from_slice(b"TEXS0003\0");
        raw.extend_from_slice(&2u32.to_le_bytes()); // frame_count = 2
        raw.extend_from_slice(&4u32.to_le_bytes()); // sheet_w
        raw.extend_from_slice(&4u32.to_le_bytes()); // sheet_h
        for image_id in [0u32, 1u32] {
            raw.extend_from_slice(&image_id.to_le_bytes());
            raw.extend_from_slice(&0.1f32.to_le_bytes());
            raw.extend_from_slice(&0.0f32.to_le_bytes());
            raw.extend_from_slice(&0.0f32.to_le_bytes());
            raw.extend_from_slice(&4.0f32.to_le_bytes());
            raw.extend_from_slice(&0.0f32.to_le_bytes());
            raw.extend_from_slice(&0.0f32.to_le_bytes());
            raw.extend_from_slice(&4.0f32.to_le_bytes());
        }

        let parsed = TexImage::from_bytes(&raw).expect("parse multi-image TEXS");
        assert_eq!(parsed.extra_images.len(), 1);
        assert_eq!(parsed.spritesheet_frames.len(), 2);
        assert_eq!(parsed.spritesheet_frames[0].image_id, 0);
        assert_eq!(parsed.spritesheet_frames[1].image_id, 1);
    }

    #[test]
    fn header_meta_and_mip_limits_skip_oversized_mips_without_decompressing() {
        let mut out = Vec::new();
        out.extend_from_slice(b"TEXV0005\0");
        out.extend_from_slice(b"TEXI0001\0");
        out.extend_from_slice(&0u32.to_le_bytes()); // Rgba8888
        out.extend_from_slice(&2u32.to_le_bytes()); // clamp_uvs
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&12u32.to_le_bytes());
        out.extend_from_slice(&12u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(b"TEXB0004\0");
        out.extend_from_slice(&1u32.to_le_bytes()); // image_count
        out.extend_from_slice(&(-1i32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // is_mp4
        out.extend_from_slice(&3u32.to_le_bytes()); // 3 mip levels: 16x16, 8x8, 4x4

        // Mip 0 (16x16) intentionally has invalid LZ4 payload to prove it is never decompressed!
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes()); // is_lz4
        out.extend_from_slice(&(16u32 * 16 * 4).to_le_bytes());
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);

        // Mip 1 (8x8) valid raw
        let mip1 = vec![0xAAu8; 8 * 8 * 4];
        out.extend_from_slice(&8u32.to_le_bytes());
        out.extend_from_slice(&8u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(mip1.len() as u32).to_le_bytes());
        out.extend_from_slice(&(mip1.len() as u32).to_le_bytes());
        out.extend_from_slice(&mip1);

        // Mip 2 (4x4) valid raw
        let mip2 = vec![0x55u8; 4 * 4 * 4];
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(mip2.len() as u32).to_le_bytes());
        out.extend_from_slice(&(mip2.len() as u32).to_le_bytes());
        out.extend_from_slice(&mip2);

        let meta = TexImage::parse_header_meta(&out).expect("header meta skips lz4");
        assert_eq!(meta.texture_width, 16);
        assert_eq!(meta.image_width, 12);
        assert!(!meta.is_video_mp4);

        let capped_chain = TexImage::from_bytes_with_limits(&out, 8, true).expect("skip mip0");
        assert_eq!(capped_chain.texture_width, 16);
        assert_eq!(capped_chain.image_width, 12);
        assert_eq!(
            (capped_chain.mip0_width, capped_chain.mip0_height),
            (16, 16)
        );
        match capped_chain.payload {
            TexPayload::GpuMipmaps { mipmaps, .. } => {
                assert_eq!(mipmaps.len(), 2);
                assert_eq!((mipmaps[0].width, mipmaps[0].height), (8, 8));
                assert_eq!((mipmaps[1].width, mipmaps[1].height), (4, 4));
            }
            other => panic!("expected GpuMipmaps, got {other:?}"),
        }

        let capped_single =
            TexImage::from_bytes_with_limits(&out, 8, false).expect("skip mip0 + no chain");
        match capped_single.payload {
            TexPayload::GpuMipmaps { mipmaps, .. } => {
                assert_eq!(mipmaps.len(), 1);
                assert_eq!((mipmaps[0].width, mipmaps[0].height), (8, 8));
            }
            other => panic!("expected GpuMipmaps, got {other:?}"),
        }
    }

    #[test]
    fn rejects_cumulative_lz4_bomb_across_mipmaps() {
        let mut out = Vec::new();
        out.extend_from_slice(b"TEXV0005\0");
        out.extend_from_slice(b"TEXI0001\0");
        out.extend_from_slice(&0u32.to_le_bytes()); // Rgba8888
        out.extend_from_slice(&0u32.to_le_bytes()); // flags
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(b"TEXB0002\0");
        out.extend_from_slice(&1u32.to_le_bytes()); // 1 image
        out.extend_from_slice(&2u32.to_le_bytes()); // 2 mips

        let valid_payload = [0u8; 64];
        let comp = lz4_flex::block::compress(&valid_payload);
        // Each mip claims 300 MiB (below MAX_TEX_MIP_BYTES = 384 MiB), sum = 600 MiB (> 512 MiB).
        let per_mip_claimed = 300u32 * 1024 * 1024;
        for _ in 0..2 {
            out.extend_from_slice(&4u32.to_le_bytes());
            out.extend_from_slice(&4u32.to_le_bytes());
            out.extend_from_slice(&1u32.to_le_bytes()); // is_lz4
            out.extend_from_slice(&per_mip_claimed.to_le_bytes());
            out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            out.extend_from_slice(&comp);
        }

        assert!(matches!(
            TexImage::from_bytes(&out),
            Err(TexError::TotalPayloadTooLarge(_))
        ));
    }
}
