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

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    let x = f32((idx & 1u) * 4u) - 1.0;
    let y = 1.0 - f32((idx & 2u) * 2u);
    var out: VsOut;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>(x * 0.5 + 0.5, 0.5 - y * 0.5);
    return out;
}

fn sample_from(uv: vec2<f32>) -> vec4<f32> {
    let c = textureSample(from_tex, tex_sampler, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)));
    if u.preview_tint > 0.5 {
        let luma = dot(c.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        let tint = vec3<f32>(0.08, 0.14, 0.28) + vec3<f32>(luma * 0.42, luma * 0.48, luma * 0.62);
        return vec4<f32>(mix(c.rgb, tint, 0.72), 1.0);
    }
    return c;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let t = clamp(u.progress, 0.0, 1.0);
    let aspect_vec = vec2<f32>(max(u.aspect, 0.1), 1.0);
    let delta = (in.uv - u.origin) * aspect_vec;
    let dist = length(delta);

    // Maximum distance from origin to the farthest screen corner so t=1.0 guarantees full coverage.
    let dx = max(u.origin.x, 1.0 - u.origin.x) * aspect_vec.x;
    let dy = max(u.origin.y, 1.0 - u.origin.y) * aspect_vec.y;
    let max_r = length(vec2<f32>(dx, dy)) + 0.10;

    let radius = mix(-0.08, max_r, t);
    let ring_d = dist - radius;
    let env = sin(t * 3.14159265);
    let wave_env = exp(-(ring_d * ring_d) / 0.0028) * env;
    let wave = sin(ring_d * 52.0 - u.raw_progress * 10.0) * wave_env;

    let dir = select(vec2<f32>(0.0, 0.0), delta / max(dist, 1e-4), dist > 1e-4);
    let uv_offset = (dir / aspect_vec) * (wave * 0.022);

    let a = sample_from(in.uv - uv_offset);
    let b = textureSample(to_tex, tex_sampler, clamp(in.uv + uv_offset * 0.65, vec2<f32>(0.0), vec2<f32>(1.0)));
    let mask = 1.0 - smoothstep(-0.045, 0.045, ring_d);

    var rgb = mix(a.rgb, b.rgb, mask);
    let caustic = pow(max(wave_env, 0.0), 1.4) * 0.28;
    rgb += vec3<f32>(0.48, 0.80, 1.0) * caustic;
    return vec4<f32>(rgb, 1.0);
}
