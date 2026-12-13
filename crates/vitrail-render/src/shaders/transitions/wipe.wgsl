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
    let dir = vec2<f32>(cos(u.angle), sin(u.angle));
    let centered = in.uv - vec2<f32>(0.5, 0.5);
    let max_proj = 0.5 * (abs(dir.x) + abs(dir.y));
    let proj = (dot(centered, dir) / max(max_proj, 1e-4)) * 0.5 + 0.5;

    let feather = 0.085;
    let sweep = mix(-feather, 1.0 + feather, t);
    let edge_dist = proj - sweep;
    let mask = 1.0 - smoothstep(-feather, feather, edge_dist);

    // Subtle refraction and luminous sheen right on the leading edge.
    let edge_env = exp(-(edge_dist * edge_dist) / (0.0018)) * sin(t * 3.14159265);
    let refract_uv = clamp(in.uv - dir * edge_env * 0.012, vec2<f32>(0.0), vec2<f32>(1.0));
    let a = sample_from(refract_uv);
    let b = textureSample(to_tex, tex_sampler, in.uv);

    var rgb = mix(a.rgb, b.rgb, mask);
    rgb += vec3<f32>(0.55, 0.78, 1.0) * (edge_env * 0.24);
    return vec4<f32>(rgb, 1.0);
}
