# Clean-Room Specification: Wallpaper Engine `TEXV` Texture Container

> **Clean-Room Notice:** Derived from structural binary observation of legitimate local `.tex` files (`TEXV0005`, `TEXI0001`, `TEXB0003`, `TEXB0004`). Contains no copyrighted code or assets.

## Observed Section Chain (Little-Endian)

Every `.tex` file consists of sequential null-terminated 9-byte ASCII magic headers:

### 1. `TEXV` Header
- `magic`: `[u8; 9]` = `"TEXV0001\0"` .. `"TEXV0005\0"`.

### 2. `TEXI` Image Metadata Header
- `magic`: `[u8; 9]` = `"TEXI0001\0"`.
- `format: u32`:
  - `0` = `RGBA8888` (`wgpu::TextureFormat::Rgba8Unorm`)
  - `4` = `DXT5` (`wgpu::TextureFormat::Bc3RgbaUnorm`)
  - `6` = `DXT3` (`wgpu::TextureFormat::Bc2RgbaUnorm`)
  - `7` = `DXT1` (`wgpu::TextureFormat::Bc1RgbaUnorm`)
  - `8` = `RG88` (`wgpu::TextureFormat::Rg8Unorm`)
  - `9` = `R8` (`wgpu::TextureFormat::R8Unorm`)
  - `10` = `RGBA16161616F` (`wgpu::TextureFormat::Rgba16Float`)
  - `11` = `R16F` (`wgpu::TextureFormat::R16Float`)
  - `12` = `BC7` (`wgpu::TextureFormat::Bc7RgbaUnorm`)
  - `13` = `BC6H` (`wgpu::TextureFormat::Bc6hRgbUfloat`)
- `flags: u32` bitmask:
  - `1 << 0` (`0x01`): `NoInterpolation` (`FilterMode::Nearest`)
  - `1 << 1` (`0x02`): `ClampUVs` (`AddressMode::ClampToEdge`)
  - `1 << 2` (`0x04`): `IsGif` (spritesheet trailer `TEXS` expected)
  - `1 << 5` (`0x20`): `IsVideoTexture` (embedded video container)
- `texture_width: u32`, `texture_height: u32`: GPU-allocated texture dimensions (often power-of-two padded).
- `image_width: u32`, `image_height: u32`: Logical artwork dimensions within the allocated texture.
- `unk_int0: u32`: Observed average/clear RGBA value (e.g., `0xFF000000`).

### 3. `TEXB` Image Payload Container
- `magic`: `[u8; 9]` = `"TEXB0001\0"` .. `"TEXB0004\0"`.
- `image_count: u32`: Number of sub-images (typically `1`; multi-image `TEXS` spritesheets store additional pages in `extra_images`).
- If version `>= 3` (`TEXB0003`, `TEXB0004`): `free_image_format: i32` (`-1` = raw/DXT mipmaps; `>= 0` = standard encoded image container such as PNG/JPEG/BMP/WebP or `35` = MP4).
- If version `>= 4` (`TEXB0004`): `is_video_mp4: u32` (`1` = payload is an embedded MP4 stream).
- For each image in `0..image_count`:
  - `mipmap_count: u32`
  - For each mipmap in `0..mipmap_count`:
    - `width: u32`, `height: u32`
    - If `TEXB0001`: `byte_size: u32`, `[u8; byte_size]` raw bytes.
    - If `TEXB0002` / `TEXB0003` / `TEXB0004`:
      - `is_lz4: u32` (`0` = raw, `1` = raw LZ4 block compressed)
      - `decompressed_size: u32`
      - `byte_size: u32`
      - `[u8; byte_size]` payload bytes.

### 4. Optional `TEXS` Spritesheet Trailer
- Present when `flags & 0x04 != 0` and remaining bytes begin with `"TEXS0001\0"` .. `"TEXS0003\0"`.
- Contains `frame_count: u32`, optional `(sheet_width: u32, sheet_height: u32)` for `TEXS0003`, and per-frame UV rectangles + frame durations.

## GPU Upload & Security Contract
- Cap LZ4 `decompressed_size <= 128 MiB` before allocating.
- Preserve `BC1`/`BC2`/`BC3` compressed blocks directly on `wgpu` when `Features::TEXTURE_COMPRESSION_BC` is available (**4x–8x VRAM savings**); fall back to clean software BC decoding only if unsupported.
- Detect embedded MP4 via `is_video_mp4 == 1`, `free_image_format == 35`, or ISO BMFF `ftyp` magic at bytes `4..8`.

## Unknowns
- Rare `TEXB` revisions beyond `0004` or esoteric `TEXI` format enum IDs (`>13`) are tracked by `vitrailctl compat-scan` and reported explicitly rather than panicking.
