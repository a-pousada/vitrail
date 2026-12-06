# Clean-Room Specification: Wallpaper Engine Shader Dialect -> GLSL 450 -> Naga WGSL

> **Clean-Room Notice:** Documents the functional translation contract between Wallpaper Engine's GLSL/HLSL hybrid shaders and Vulkan GLSL 450 / WebGPU WGSL. Vitrail ships 100% original AGPL-3.0 stdlib fallback implementations and never redistributes Wallpaper Engine shader files.

## Observed Dialect Features
1. **Conditional GLSL Mode:** Shaders guard GLSL vs HLSL specifics with `#if GLSL` / `#ifdef HLSL`. Defining `#define GLSL 1` and `#define HLSL 0` activates the native GLSL branch.
2. **Metadata Comments:**
   - `// [COMBO] {"material":"...", "combo":"NAME", "type":"options", "default":0}` declares default combo macro values unless overridden by the material/effect pass `combos` map.
   - `uniform <type> <name>; // {"material":"<key>", "default":...}` binds pass `constantshadervalues` (matched case-insensitively against `"material"` or uniform name without `g_` prefix) and `project.json` user properties.
3. **Preprocessor Extensions:**
   - `#include "common.h"` etc. resolved via `SceneVfs` (`shaders/<path>`) with fallback to Vitrail's clean-room AGPL-3.0 stdlib.
   - `#require <Feature>` directives stripped cleanly.
4. **Legacy GLSL 120 + HLSL Intrinsics:**
   - `attribute` -> `layout(location = N) in`, `varying` -> matched `layout(location = K) out/in`, `gl_FragColor` -> `layout(location = 0) out vec4 _vitrail_frag_color`.
   - `CAST2(x)`, `CAST3(x)`, `CAST4(x)`, `CAST3X3(x)`, `CAST4X4(x)`, `frac(x)`, `saturate(x)`, `lerp(a,b,t)`, `atan2(y,x)`, `ddx(x)`, `ddy(x)`, `mul(a, b)` overloads, `texSample2D(s, uv)`, `texSample2DLod(s, uv, lod)`.
   - Precision qualifiers (`highp`, `mediump`, `lowp`) stripped as no-op macros.

## Vulkan GLSL 450 & Naga WGSL Mapping
- **Uniform Packing (`set = 0, binding = 0`):** All active scalar/vector/matrix `uniform` declarations (after evaluating `#if`/`#ifdef` guards) are grouped into a single `std140` block `VitrailUniforms` with recorded field byte offsets in `UniformLayout`.
- **Separate Textures & Samplers (`set = 0, binding = 1 + N*2` / `2 + N*2`):**
  ```glsl
  layout(set = 0, binding = 1) uniform texture2D _vitrail_tex_0;
  layout(set = 0, binding = 2) uniform sampler _vitrail_samp_0;
  #define g_Texture0 sampler2D(_vitrail_tex_0, _vitrail_samp_0)
  ```
  Verified directly against `naga 30.0.2` (`glsl-in` -> `Validator` -> `wgsl-out`).
- **Standard Engine Uniforms:** `g_ModelViewProjectionMatrix`, `g_ModelMatrix`, `g_ViewProjectionMatrix`, `g_Time`, `g_Frametime`, `g_Daytime`, `g_Screen` (`[w, h, w/h]`), `g_PointerPosition` (`[u, v]`), `g_Color4`, `g_Alpha`, `g_Brightness`, `g_TextureNResolution` (`[tex_w, tex_h, img_w, img_h]`).
- **Disk Cache:** Validated `(vert_wgsl, frag_wgsl, ShaderReflection)` entries are keyed by `BLAKE3(vert_src || frag_src || sorted_combos || compiler_version)` under `$XDG_CACHE_HOME/vitrail/shader_cache/`.

## Coordinate & FBO Y-Convention
- Base scene layers use Wallpaper Engine orthographic coordinates (`Y` up in world space, texture UV `(0,0)` top-left matching `wgpu`/D3D11).
- Offscreen FBO effect passes render fullscreen quads with top-left `(0,0)` UV so chained ping-pong passes preserve orientation without flipping upside-down.
