struct TransitionUniforms {
    resolution: vec2<f32>,
    origin: vec2<f32>,
    progress: f32,
    raw_progress: f32,
    angle: f32,
    seed: f32,
    aspect: f32,
    preview_tint: f32,
    grid_cols: u32,
    grid_rows: u32,
};

@group(0) @binding(0) var<uniform> u: TransitionUniforms;
@group(0) @binding(1) var from_tex: texture_2d<f32>;
@group(0) @binding(2) var to_tex: texture_2d<f32>;
@group(0) @binding(3) var tex_sampler: sampler;

fn hash21(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7)) + u.seed * 41.3) * 43758.5453);
}

fn value_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    let a = hash21(i);
    let b = hash21(i + vec2<f32>(1.0, 0.0));
    let c = hash21(i + vec2<f32>(0.0, 1.0));
    let d = hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, s.x), mix(c, d, s.x), s.y);
}

fn fbm3(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var acc = 0.0;
    var amp = 0.5;
    for (var i: i32 = 0; i < 3; i = i + 1) {
        acc += amp * value_noise(p);
        p = p * 2.05 + vec2<f32>(11.3, 7.9);
        amp *= 0.5;
    }
    return acc;
}

fn erosion_time(uv: vec2<f32>) -> f32 {
    let dir = vec2<f32>(cos(u.angle), sin(u.angle));
    let centered = uv - vec2<f32>(0.5, 0.5);
    let max_proj = 0.5 * (abs(dir.x) + abs(dir.y));
    let sweep = (dot(centered, dir) / max(max_proj, 1e-4)) * 0.5 + 0.5;
    let aspect_vec = vec2<f32>(max(u.aspect, 0.1), 1.0);
    let n = fbm3(uv * aspect_vec * 4.5);
    return clamp(sweep * 0.56 + n * 0.16, 0.0, 0.66);
}

fn tint_preview(rgb: vec3<f32>) -> vec3<f32> {
    if u.preview_tint > 0.5 {
        let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        let tint = vec3<f32>(0.08, 0.14, 0.28) + vec3<f32>(luma * 0.42, luma * 0.48, luma * 0.62);
        return mix(rgb, tint, 0.72);
    }
    return rgb;
}

// ---------- Pass 1: Base surface (to_tex + uneroded from_tex) ----------

struct BaseVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_base(@builtin(vertex_index) idx: u32) -> BaseVsOut {
    let x = f32((idx & 1u) * 4u) - 1.0;
    let y = 1.0 - f32((idx & 2u) * 2u);
    var out: BaseVsOut;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>(x * 0.5 + 0.5, 0.5 - y * 0.5);
    return out;
}

@fragment
fn fs_base(in: BaseVsOut) -> @location(0) vec4<f32> {
    let t = clamp(u.progress, 0.0, 1.0);
    let from_c = tint_preview(textureSample(from_tex, tex_sampler, in.uv).rgb);
    let to_c = textureSample(to_tex, tex_sampler, in.uv).rgb;

    let start_t = erosion_time(in.uv);
    // Crisp sandy erosion edge revealing to_tex cleanly as the wavefront passes.
    let eroded = smoothstep(start_t - 0.025, start_t + 0.055, t);
    let rgb = mix(from_c, to_c, eroded);
    return vec4<f32>(rgb, 1.0);
}

// ---------- Pass 2: Instanced analytical curl-flow sand grains ----------

struct GrainVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local_uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_grain(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> GrainVsOut {
    var out: GrainVsOut;
    let cols = max(u.grid_cols, 1u);
    let rows = max(u.grid_rows, 1u);
    let col = iid % cols;
    let row = iid / cols;

    let cell_f = vec2<f32>(f32(col), f32(row));
    let jx = hash21(cell_f + vec2<f32>(3.1, 7.7));
    let jy = hash21(cell_f + vec2<f32>(19.4, 2.3));
    let uv_base = (cell_f + vec2<f32>(0.2 + 0.6 * jx, 0.2 + 0.6 * jy)) / vec2<f32>(f32(cols), f32(rows));

    let t = clamp(u.progress, 0.0, 1.0);
    let start_t = erosion_time(uv_base) + (jx - 0.5) * 0.03;
    let span = 0.28 + 0.14 * jy;
    let local_t = (t - start_t) / span;

    // Cull inactive grains completely outside clip volume (zero fragment cost).
    if local_t <= 0.001 || local_t >= 0.999 {
        out.pos = vec4<f32>(2.0, 2.0, 0.0, 1.0);
        out.local_uv = vec2<f32>(0.0, 0.0);
        out.color = vec4<f32>(0.0);
        return out;
    }

    // Analytical curl-like wind + ribbon swirl displacement (deterministic at any frame rate).
    let dir = vec2<f32>(cos(u.angle), sin(u.angle));
    let perp = vec2<f32>(-dir.y, dir.x);
    let phase = uv_base.x * 11.0 + uv_base.y * 8.0 + u.seed * 6.2831853 + jx * 4.0;
    let swirl = sin(phase + local_t * 5.2) * 0.045 * local_t;
    let curl_y = cos(phase * 0.7 - local_t * 4.1) * 0.035 * local_t * local_t;
    let drift = dir * (0.14 * local_t + 0.22 * local_t * local_t);
    let ribbon_arc = perp * (swirl + 0.05 * sin(local_t * 3.14159265) * (jy - 0.5)) + vec2<f32>(0.0, curl_y);

    let aspect_inv = vec2<f32>(1.0 / max(u.aspect, 0.1), 1.0);
    let grain_uv = uv_base + (drift + ribbon_arc) * aspect_inv;

    // Sample true pixel color from from_tex (requires VERTEX | FRAGMENT visibility).
    let sampled = textureSampleLevel(from_tex, tex_sampler, clamp(uv_base, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
    let grain_rgb = tint_preview(sampled.rgb);

    // Quad corner in [-1..1] from 6-vertex triangle strip / pair.
    var corner = vec2<f32>(0.0, 0.0);
    switch vid {
        case 0u: { corner = vec2<f32>(-1.0, -1.0); }
        case 1u: { corner = vec2<f32>( 1.0, -1.0); }
        case 2u: { corner = vec2<f32>( 1.0,  1.0); }
        case 3u: { corner = vec2<f32>(-1.0, -1.0); }
        case 4u: { corner = vec2<f32>( 1.0,  1.0); }
        default: { corner = vec2<f32>(-1.0,  1.0); }
    }

    // Grain size in pixels: starts near cell spacing, tapers smoothly as it disperses.
    let cell_px = max(u.resolution.x / f32(cols), u.resolution.y / f32(rows));
    let life_scale = (1.0 - 0.55 * local_t) * (0.75 + 0.5 * jx);
    let radius_px = clamp(cell_px * 0.72 * life_scale, 1.5, 9.0);
    let half_ndc = (vec2<f32>(radius_px, radius_px) / max(u.resolution, vec2<f32>(1.0, 1.0))) * 2.0;

    let center_ndc = vec2<f32>(grain_uv.x * 2.0 - 1.0, 1.0 - grain_uv.y * 2.0);
    out.pos = vec4<f32>(center_ndc + corner * half_ndc, 0.0, 1.0);
    out.local_uv = corner;

    // Smooth fade-in on liftoff and fade-out at end of travel.
    let alpha = smoothstep(0.0, 0.12, local_t) * (1.0 - smoothstep(0.55, 1.0, local_t));
    out.color = vec4<f32>(grain_rgb, alpha * 0.94);
    return out;
}

@fragment
fn fs_grain(in: GrainVsOut) -> @location(0) vec4<f32> {
    let r2 = dot(in.local_uv, in.local_uv);
    if r2 > 1.0 {
        discard;
    }
    let soft = 1.0 - smoothstep(0.35, 1.0, r2);
    return vec4<f32>(in.color.rgb, in.color.a * soft);
}
