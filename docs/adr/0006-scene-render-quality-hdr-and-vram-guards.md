# ADR-0006: Scene Render Quality, Optional HDR/Bloom, and VRAM OOM Guards

- **Status:** Accepted
- **Date:** 2026-12-07

## Context

Live QA on 3440x1440 ultrawide monitors showed two competing failure modes in 2D Scene rendering:
1. Capping effect FBOs at 2048px and uploading only mip level 0 caused visible blur on 1440p/4K scenes, while missing HDR/bloom and centered-only cropping degraded lighting and ultrawide framing.
2. Conversely, heavy Workshop scenes with multiple 4K/8K textures can exhaust GPU VRAM (`OutOfMemory`) if uploaded unboundedly or duplicated across monitors.

## Decision

`crates/vitrail-render/src/scene.rs` and `crates/vitrail-proto/src/lib.rs` balance fidelity with strict VRAM protection:

- **Sharpness & Fidelity:** Raise `MAX_EFFECT_FBO_DIM` to `3840` (clamped by `device.limits().max_texture_dimension_2d`), upload contiguous `TEX` mipmap chains (`mip_level_count > 1`) with linear mip filtering, allocate `Rgba16Float` HDR FBOs when `bloom` is enabled (or `VITRAIL_HDR_FBO=1`) with a quarter-res separable bloom pass, isolate `composelayer` (`copybackground: false`) groups into offscreen FBOs, and expose `align_x`/`align_y` (`0.0..=1.0`) for `Cover`/`Contain` framing.
- **VRAM OOM Guards:** Clamp RGBA8 texture uploads to `MAX_UPLOAD_RGBA8_DIM = 4096` (bilinear downscale), flush staged uploads every `TEXTURE_UPLOAD_FLUSH_BYTES = 64 MiB`, wrap GPU allocations in `wgpu` `OutOfMemory` error scopes, and deduplicate textures across outputs via `Weak<SharedGpuTexture>` (`gpu.rs`).

## Consequences

- **Crisp 1440p/4K & ultrawide presentation** without sacrificing multi-monitor VRAM stability.
- **Bounded memory:** Oversized textures gracefully downscale instead of aborting `vitraild`.
