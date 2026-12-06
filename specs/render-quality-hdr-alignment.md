# Clean-Room Specification: 2D Scene Sharpness, Mipmaps, HDR/Bloom, and Ultrawide Alignment

> Status: **Draft Specification** (tracking PR seeded prior to implementation; see issue #7).

## Observations
- In `crates/vitrail-render/src/scene.rs`:
  - `MAX_EFFECT_FBO_DIM` is fixed at `2048`, capping effect ping-pong and offscreen FBO dimensions even when layers or outputs are 3440×1440, 3840×2160, or 5120×2160.
  - `TEX` GPU texture creation sets `mip_level_count: 1`, discarding decoded mipmap levels parsed by `vitrail-format`.
  - Scene and effect render targets use 8-bit `Rgba8Unorm`; `scene.json` `bloom`, `bloomstrength`, and `bloomthreshold` fields are parsed in `vitrail-format` without an active bloom post-process pass.
- In `crates/vitrail-render/src/scene_blit.wgsl` and `video_yuv.wgsl`:
  - `Cover` aspect-ratio cropping centers at hardcoded `0.5` along both axes.
  - `g_PointerPosition` does not adjust for `Cover` viewport cropping on non-16:9 displays (e.g. 21:9 ultrawide).

## Inferences
- Removing the `2048` cap in favor of adaptive FBO sizing (bounded by device limits and output/layer dimensions) and minimizing intermediate bilinear passes preserves native 4K/5K sharpness on 3440×1440+ displays.
- Uploading full `TEX` mipmap chains (`mip_level_count > 1`) prevents high-frequency shimmer and minification aliasing on downscaled layers.
- Optional `Rgba16Float` HDR FBOs paired with a thresholded separable 2D bloom pass prevent additive light shaders from clipping harshly at `1.0`.
- Parameterizing `align_x` / `align_y` (`0.0..=1.0`, default `0.5`) across `WallpaperSpec`, IPC, CLI, UI, and blit shaders enables per-monitor framing on ultrawide and vertical displays, while inverse-mapping pointer coordinates keeps parallax/interactive hit-testing aligned.

## Unknowns
- Memory and bandwidth trade-off of `Rgba16Float` vs `Rgba8Unorm` on lower-VRAM GPUs when multiple 4K effect chains run concurrently (likely gated by a config/auto capability check).
- Exact per-scene bloom threshold calibration across legacy vs modern `scene.json` versions.

## Implementation Checklist
- [ ] Adaptive effect/scene FBO sizing (remove `MAX_EFFECT_FBO_DIM = 2048` bottleneck).
- [ ] Upload full `TEX` mipmap chains (`mip_level_count > 1`) in `crates/vitrail-render/src/scene.rs`.
- [ ] Optional `Rgba16Float` HDR FBOs + 2D bloom pass driven by `bloom` / `bloomstrength` / `bloomthreshold`.
- [ ] `align_x` / `align_y` (`0.0..=1.0`) in `WallpaperSpec`, `vitrail-proto`, `vitrail-cli`, `vitrail-ui`, `scene_blit.wgsl`, and `video_yuv.wgsl`.
- [ ] `Cover`-crop-aware `g_PointerPosition` remapping.
- [ ] `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
