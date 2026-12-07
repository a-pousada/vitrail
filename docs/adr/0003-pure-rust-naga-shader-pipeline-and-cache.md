# ADR-0003: Pure-Rust Naga Shader Pipeline and BLAKE3 Disk Cache

- **Status:** Accepted
- **Date:** 2026-12-07

## Context

Wallpaper Engine scenes ship hundreds of custom GLSL/HLSL-hybrid fragment and vertex shaders using `#include` stdlib headers, `#define` combo permutations, and non-standard syntax (such as HLSL vector swizzles, mixed-type overloads, and implicit type coercions). Shelling out to external C++ toolchains (`glslangValidator` + `SPIRV-Cross`) adds heavy runtime dependencies, process-spawn latency, and cross-distro packaging friction.

## Decision

`crates/vitrail-shader` implements an in-process, pure-Rust compilation pipeline:

1. `preprocess.rs`: resolves `#include` directives against `SceneVfs` and our clean-room AGPL stdlib (`stdlib.rs`), expanding combo `#define` flags.
2. `rewrite.rs`: translates Wallpaper Engine GLSL/HLSL idioms into valid Vulkan GLSL 450, aligning vertex/fragment `@location` interfaces (including varying arrays).
3. `naga_fixup.rs`: parses GLSL via `naga 30` (`glsl-in`), normalizes typed Naga IR (`normalize_hlsl_ir`), and emits WGSL (`wgsl-out`) for `wgpu`.
4. `cache.rs`: persists compiled WGSL keyed by a BLAKE3 hash of inputs and `COMPILER_CACHE_VERSION`.

## Consequences

- **Zero external shader compiler binaries:** Builds and runs identically across NixOS, Arch/CachyOS, and other Linux distributions.
- **Fast warm reloads:** Validated WGSL is reused across restarts via the BLAKE3 cache.
- **Cache invalidation invariant:** Whenever `preprocess.rs`, `stdlib.rs`, `rewrite.rs`, or `naga_fixup.rs` changes emitted WGSL, `COMPILER_CACHE_VERSION` must be bumped so stale cached shaders are regenerated.
