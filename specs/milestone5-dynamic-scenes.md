# Milestone 5 Clean-Room Specification: Dynamic Scene Features

This document specifies the clean-room binary and runtime contracts for Milestone 5 dynamic scene features in Vitrail:
1. **Puppet Warp Skeletal Meshes (`MDLV` / `MDLS` / `MDLA`)**
2. **Particle Systems (`particles/*.json`)**
3. **Sandboxed `SceneScript` Runtime (ECMAScript / QuickJS)**
4. **Textureless `solidlayer` / `"flat"` Layers**
5. **Demand-Driven PipeWire/PulseAudio Desktop Monitor FFT Audio Reactivity**

---

## 1. Puppet Warp Skeletal Meshes (`*.mdl`)

### Observations
Surveyed across 214 local Workshop `431960` `.mdl` files (`MDLV0013`..`MDLV0023`):
- **Header (`MDLV`):**
  - Magic: 9-byte null-terminated ASCII string `"MDLV0013\0"` through `"MDLV0023\0"` (prefix `"MDLV00"`).
  - Three `u32` little-endian header fields (12 bytes; `h0` encodes vertex format flags on legacy `MDLV <= 0014`).
  - Null-terminated ASCII `material` path string.
  - Versioned submesh header between `material` and `vertex_byte_len`:
    - `MDLV <= 0014`: 1 `u32` (`submesh_flags`), `vertex_format` inherited from `h0`.
    - `MDLV 0015..0016`: 1 `u32` (`submesh_flags`), followed by `vertex_format: u32`.
    - `MDLV >= 0017`: 7 `u32` fields (28 bytes: `submesh_flags` + 6-float AABB), followed by `vertex_format: u32`.
  - `vertex_byte_len: u32`: byte length of interleaved vertex buffer. Observed vertex formats:
    - `0x00000009` (**20 bytes**): `pos: [f32; 3]` (`+0`), `uv: [f32; 2]` (`+12`)
    - `0x0000000f` (**48 bytes**, static 3D mesh): `pos: [f32; 3]` (`+0`), `normal: [f32; 3]` (`+12`), `tangent: [f32; 4]` (`+24`), `uv: [f32; 2]` (`+40`)
    - `0x01800009` (**52 bytes**, legacy skinned puppet): `pos: [f32; 3]` (`+0`), `bone_indices: [u32; 4]` (`+12`), `bone_weights: [f32; 4]` (`+28`), `uv: [f32; 2]` (`+44`)
    - `0x0180000f` (**80 bytes**, skinned puppet): `pos: [f32; 3]` (`+0`), `bone_indices: [u32; 4]` (`+40`), `bone_weights: [f32; 4]` (`+56`), `uv: [f32; 2]` (`+72`)
  - `index_byte_len: u32`: byte length of `u16` little-endian triangle index list (`index_byte_len / 2` indices).
- **Skeleton Section (`MDLS`):**
  - Located by scanning forward after the index buffer for magic prefix `b"MDLS00"` (9-byte null-terminated string, e.g., `"MDLS0003\0"`).
  - `end_offset: u32`, `num_bones: u32`.
  - Per bone (`0..num_bones`):
    - Null-terminated C-string `name`
    - `bone_type: u32`
    - `parent_idx: i32` (`-1` for root bones)
    - `mat_size: u32` (`64`, 16 `f32` column-major `bind_local` 4x4 matrix)
    - `bind_local: [f32; 16]`
    - Null-terminated C-string `ik` (optional IK descriptor / empty string)
- **Animation Section (`MDLA`):**
  - Located by scanning forward after `MDLS` for magic prefix `b"MDLA00"` (9-byte null-terminated string, e.g., `"MDLA0006\0"`).
  - `end_offset: u32`, `num_anims: u32`.
  - Per animation (`0..num_anims`):
    - `anim_id: u32`, `unknown: u32`
    - Null-terminated C-string `name`
    - Null-terminated C-string `mode` (`"loop"`, `"mirror"`, or `"single"`)
    - `fps: f32`, `frame_count: u32`, `unknown2: u32`, `num_tracks: u32`
    - Per track (`0..num_tracks`, aligned to bones):
      - `flags: u32`, `track_bytes: u32`
      - `track_bytes / 36` keyframes, each 9 `f32`s: `pos: [f32; 3]`, `angles_rad: [f32; 3]`, `scale: [f32; 3]`
    - Followed by trailing event header (35 bytes when `event_count == 0`; safely skipped via `MDLA` bounds or next-animation sync).

### Inferences
- Bind-pose world transform for bone `i` is `world_bind[i] = world_bind[parent] * bind_local[i]`.
- At playback frame `f`, each bone's animated local matrix is constructed from keyframe `TRS` (`T(pos) * Rz(ang.z) * Ry(ang.y) * Rx(ang.x) * S(scale)`), linearly interpolated between adjacent frames with wrap behavior dictated by `mode` (`loop`, `mirror`, `single`).
- Skinning matrix for bone `i` is `world_anim[i] * inv(world_bind[i])`; each vertex position is transformed by 4-weight linear blend skinning (`sum_k weight[k] * (skin[idx[k]] * pos)`).
- Normalized by `(layer.size[0], layer.size[1])`, skinned puppet vertex coordinates map directly into the `[-0.5 .. +0.5]` `SceneVertex` quad space used by Vitrail's effect ping-pong and main scene passes.

### Unknowns
- Non-skinned 3D vertex formats (`vertex_format != 0x0180000f`), morph targets / blendshapes, and non-zero animation event payloads.

---

## 2. Particle Systems (`particles/*.json`)

### Observations
Surveyed across 161 local Workshop `particles/*.json` files:
- Top-level fields: `material`, `maxcount`, `starttime` (prewarm seconds), `sequencemultiplier`, `emitter[]`, `initializer[]`, `operator[]`, `renderer[]`, `controlpoint[]`, `children[]`, `flags`.
- **Emitters:** `sphererandom` (`rate`, `origin`, `distancemin`, `distancemax`, `directions`, `instantaneous`, `audioprocessingmode`, `audioprocessingbounds`), `boxrandom` (`rate`, `origin`, `distancemin`, `distancemax`, `directions`, `instantaneous`).
- **Initializers:** `lifetimerandom`, `sizerandom`, `colorrandom`, `velocityrandom`, `rotationrandom`, `alpharandom`, `turbulentvelocityrandom`, `angularvelocityrandom`.
- **Operators:** `movement` (`gravity`, `drag`), `alphafade` (`fadeintime`, `fadeouttime`), `sizechange`, `turbulence` (`speedmin`, `speedmax`, `timescale`, `scale`, `audioprocessingmode`, `audioprocessingbounds`), `oscillatealpha`, `angularmovement`, `oscillateposition`, `controlpointattract`, `colorchange`, `oscillatesize`, `alphachange`, `vortex`.
- **Renderers:** `sprite`, `spritetrail` (`length`, `maxlength`), `ropetrail`, `rope` (`segments`, `subdivision`).
- **Control Points:** `{ id, flags, offset, locktopointer }` (bit `0x1` or explicit `locktopointer: true` tracks live pointer coordinates in scene space).
- **Scene Overrides (`objects[].instanceoverride`):** `{ rate, lifetime, alpha, count, size, speed, colorn }` multiply or override base particle parameters per scene instance.

### Inferences
- Particle simulation runs CPU-side per instance with a deterministic PRNG (`xorshift64`) and fixed-cap stepping (dt clamped to `0.05s`), prewarmed by `starttime` on load.
- Batched vertex emission outputs camera-facing quads/trails (`ParticleVertex { position: [f32; 3], tex_coord: [f32; 2], color: [f32; 4] }`) respecting `TEXS` spritesheet frames (`sequencemultiplier`) and material blending (`normal`, `additive`, `translucent`).
- When a particle material omits a texture, Vitrail binds a procedural `64x64` soft radial glow texture.

### Unknowns
- Multi-pass custom particle shaders beyond standard sprite/additive/translucent blending and 3D perspective camera projection for particle systems.

---

## 3. Sandboxed `SceneScript` Runtime

### Observations
Surveyed across 16 local Workshop scenes containing `SceneScript`:
- Scripts are attached to `SceneValue` JSON objects (`{ "value": ..., "script": "...", "scriptproperties": {...} }`) on layer properties (`visible`, `alpha`, `origin`, `scale`, `angles`, `color`, `text`), effect pass `constantshadervalues.*`, and `instanceoverride.*`.
- Scripts are ES modules exporting any subset of:
  - `export function init(value)`
  - `export function update(value)`
  - `export function applyUserProperties(userProperties)`
  - `export function cursorClick(event)`
- Observed host API surface:
  - `thisLayer` (`origin`, `scale`, `angles`, `size`, `alpha`, `visible`, `color`, `name`, `id`, `getEffect`, `getAnimationLayer`)
  - `thisScene` (`getLayer`, `getLayerCount`, `getLayerIndex`, `createLayer`, `sortLayer`, `camerashake`, `getCameraTransforms`, `setCameraTransforms`)
  - `thisObject` (alias for `thisLayer`)
  - `engine` (`userProperties`, `runtime`, `frametime`, `canvasSize`, `registerAudioBuffers(resolution)`)
  - `input` (`cursorWorldPosition`, `cursorLeftDown`, `cursorScreenPosition`)
  - Math/Utility globals: `Vec2`, `Vec3`, `Vec4`, `Mat3`, `Mat4`, `WEMath`, `WEVector`, `WEColor`, `shared`, `console`.
- **Empirical Behavioral Quirks:**
  1. Scripts targeting boolean properties (e.g., `visible`) may return negative numbers (`-1`) to signify `false` — numeric returns for boolean targets must coerce via `n > 0.0` rather than standard JS `Boolean(n)`.
  2. Scripts compare `thisLayer === thisScene.getLayer(idx)` with strict identity `===` — host `Layer` proxy objects must be cached per scene object index so identical layers always resolve to the exact same JS object reference.
  3. Scripts may call `console.log(...)` on every frame — route to `tracing::trace!`, never stdout or `info!`.

### Inferences
- QuickJS (`rquickjs 0.15.0`) provides a clean-room, embeddable ES2023 runtime with deterministic sandboxing: `32 MiB` memory limit, `512 KiB` stack limit, and a per-invocation `15 ms` interrupt deadline to guard against infinite loops.
- No filesystem, network, process, or timer host bindings are exposed to scripts.

### Unknowns
- Dynamic `thisScene.createLayer` instantiation of arbitrary new asset templates at runtime (currently handled gracefully as a stub/no-op returning a valid dummy layer proxy when unsupported).

---

## 4. Textureless `solidlayer` / `"flat"` Layers

### Observations
- `models/util/solidlayer.json` declares `"solidlayer": true` and references `materials/util/solidlayer.json` whose pass uses shader `"flat"` and an empty `textures` list.
- Previously skipped because `base_tex_ref` resolved to `None`.

### Inferences
- Solid layers are rendered using a sentinel texture key (`"__vitrail_solid_white__"`) mapped to a `1x1` opaque white RGBA8 fallback texture, tinted by the layer's `color * alpha` and drawn at `size * scale`, participating fully in effect chains and `SceneScript` property animation.

---

## 5. PipeWire / PulseAudio Desktop Monitor FFT Audio Reactivity

### Observations
- 54 shaders in the local Workshop corpus declare `g_AudioSpectrum{16,32,64}{Left,Right}` uniforms (already detected by `ShaderReflection.uses_audio` in `vitrail-shader`).
- `SceneScript` calls `engine.registerAudioBuffers(resolution)` (`16`, `32`, or `64`) expecting `.left`, `.right`, and `.average` float arrays.
- Particle emitters and turbulence operators may specify `audioprocessingmode > 0` with `audioprocessingbounds: [low, high]`.
- In GLSL `std140` uniform blocks, `float arr[N]` elements have a **16-byte stride** (`field.offset + i * 16`).

### Inferences
- Audio capture is **strictly demand-driven**: started only when the active scene uses audio (shader reflection, particle audio operators, or `SceneScript` `registerAudioBuffers`) and closed immediately when paused or switched to a silent scene.
- **Privacy Guarantee:** Capture via `libpulse-simple-binding` (`PulseDirection::Record`) **MUST ALWAYS** pass `device = Some("@DEFAULT_MONITOR@")` (desktop output monitor) and **NEVER** `None` (which opens the user's default microphone).
- A 2048-sample stereo capture ring feeds a Hann-windowed `rustfft` transform per channel, binned logarithmically across `35 Hz .. 16 kHz` into 16/32/64 bands with perceptual high-frequency tilt and asymmetric attack/release smoothing.

### Unknowns
- Per-application audio source filtering beyond `@DEFAULT_MONITOR@` (future enhancement via native PipeWire stream routing).
