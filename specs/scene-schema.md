# Clean-Room Specification: Scene Graph & Material Schema (`scene.json`)

> **Clean-Room Notice:** Derived from structural JSON observation of legitimate local `scene.json`, `models/*.json`, `materials/*.json`, `effects/*/effect.json`, and `project.json` manifests.

## Observed Document Hierarchy

1. **`scene.json` (Root):**
   - `camera`: `{ eye, center, up }` (space-separated `vec3` strings).
   - `general`:
     - `orthogonalprojection`: `{ width: u32, height: u32 }` — canonical 2D canvas coordinate space (`origin` `(0,0)` bottom-left, `(width, height)` top-right).
     - `clearcolor`: `"r g b"` space-separated floats (`0..1`).
     - `cameraparallax`: `bool`, `cameraparallaxamount`: `f32`, `cameraparallaxdelay`: `f32`, `cameraparallaxmouseinfluence`: `f32`.
     - `camerashake`: `bool`, `camerashakeamplitude`: `f32`, `camerashakeroughness`: `f32`, `camerashakespeed`: `f32`.
     - `bloom`: `bool`, `bloomstrength`: `f32`, `bloomthreshold`: `f32`.
   - `objects[]` (rendered back-to-front):
     - **Image layer:** has `"image": "models/<name>.json"`, `origin`, `size`, `scale`, `angles`, `parallaxDepth`, `alpha`, `color`, `colorBlendMode`, `visible`, `copybackground`, `effects[]`.
     - **Particle layer:** has `"particle": "particles/<name>.json"` (parsed in M3 for telemetry; rendered in M5).
     - **Sound / Light / Text / 3D Model:** tolerated without failing scene loading.

2. **Polymorphic Property-Bound Values (`SceneValue<T>`):**
   - Any numeric, boolean, or vector field in `scene.json`, `materials/*.json`, or `effects/*.json` may appear either as:
     - Direct JSON scalar/string (e.g., `true`, `0.85`, `"1 0.5 0"`), **OR**
     - Property-binding object `{ "value": <T>, "user": "<property_key>", "script": "..." }`.
   - When `"user"` is present, runtime overrides from `project.json` (`WallpaperSpec::Scene { properties }`) replace `"value"` live.

3. **`models/<name>.json`:**
   - `{ "material": "materials/<name>.json", "autosize": bool, "width": f32, "height": f32, "fullscreen": bool }`.

4. **`materials/<name>.json`:**
   - `{ "passes": [ { "shader": "<name>", "blending": "translucent"|"additive"|"normal"|"screen"|"multiply"|"disabled", "cullmode": "nocull"|..., "depthtest": "disabled"|..., "depthwrite": "disabled"|..., "combos": { "<KEY>": <i32> }, "constantshadervalues": { "<Key>": <SceneValue> }, "textures": [ "<tex_name_or_rt>", ... ] } ] }`.

5. **`effects/<name>/effect.json` & Layer Effect Overrides:**
   - Defines `passes[]` (referencing `materials/effects/<name>.json`, optional `target` FBO and `bind` texture remaps) and `fbos[]`.
   - Each layer's `effects[]` entry supplies `{ file, visible, passes: [{ combos, constantshadervalues, textures }] }` overriding the base effect definition per pass.

6. **`project.json` User Properties (`general.properties`):**
   - Keyed map of `{ type: "slider"|"bool"|"checkbox"|"color"|"combo"|"text"|"textinput", text, value, order, min, max, editable, options }`.

## Unknowns
- Complex multi-target named FBO dependency graphs with custom `bind` slot remappings beyond standard ping-pong chains are tracked in `vitrailctl compat-scan` for incremental expansion.
