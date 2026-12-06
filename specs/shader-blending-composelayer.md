# Clean-Room Specification: Shader Compatibility, Effect Pass Blending, and Isolated `composelayer` FBOs

> Status: **Draft Specification** (tracking PR seeded prior to implementation; see issue #8).

## Observations
- `crates/vitrail-shader/src/rewrite.rs`:
  - `effects/godrays_gaussian` fails `wgpu::Device::create_render_pipeline` validation with `Location[7] Float32x2 ... is not provided by the previous stage outputs` when fragment varyings/arrays do not match vertex stage outputs.
  - Across 234 local scenes in `compat-scan`, `696/748` unique shaders (`93.0%`) pass Naga validation; the remaining ~52 failures cluster around `audio_ring`, `chromatic_aberration`/`old_film`, `depth_map`/`blur_gaussian`, `getFrequency`, `iris_follow_cursor`, and `lens_flare_sun`.
- `crates/vitrail-shader/src/stdlib.rs`:
  - Seven clean-room include stubs (`common_blur.h`, `common_composite.h`, `common_fog.h`, `common_perspective.h`, `common_pbr.h`, `common_pbr_2.h`, `common_particles.h`) are currently empty or minimal.
- `crates/vitrail-render/src/scene.rs`:
  - `PreparedEffectPass` sets `blend: BlendKind::Opaque` unconditionally rather than reading the material pass blend mode.
  - `composelayer` objects with `copybackground == Some(false)` are skipped rather than rendered into an isolated offscreen FBO for child-layer composition.

## Inferences
- Aligning varying/array `@location(N)` allocation and vertex-to-fragment stage export structs in `rewrite.rs` eliminates `create_render_pipeline` stage interface mismatches.
- Implementing the missing clean-room GLSL/HLSL helper definitions in `stdlib.rs` and fixing Naga-rejected patterns in the top failure buckets raises unique shader compatibility above `97%`.
- Honoring per-pass `blending` on `PreparedEffectPass` and rendering `composelayer` (`copybackground: false`) into an isolated offscreen FBO fixes multi-part body/scene assembly and additive/translucent effect compositing.

## Unknowns
- Whether any remaining `compat-scan` shader buckets rely on multi-pass material flags or 3D-only uniforms not yet modeled in `vitrail-shader`.
- Nesting depth limits and FBO reuse strategy for nested `composelayer` hierarchies.

## Implementation Checklist
- [ ] Fix varying/array location matching in `crates/vitrail-shader/src/rewrite.rs` + unit tests (eliminating `effects/godrays_gaussian` pipeline error).
- [ ] Resolve top Naga validation failure buckets + populate needed clean-room helpers in `crates/vitrail-shader/src/stdlib.rs`.
- [ ] Respect per-pass material blend modes in `PreparedEffectPass` (`crates/vitrail-render/src/scene.rs`).
- [ ] Implement isolated offscreen FBO composition for `composelayer` (`copybackground: false`).
- [ ] Verify with `compat-scan` before/after scorecard, `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
