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

fn hash22(p: vec2<f32>) -> vec2<f32> {
    let q = vec2<f32>(
        dot(p, vec2<f32>(127.1, 311.7)) + u.seed * 19.31,
        dot(p, vec2<f32>(269.5, 183.3)) + u.seed * 41.17
    );
    return fract(sin(q) * 43758.5453);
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
    let cells = 6.5;
    let p = in.uv * aspect_vec * cells;
    let base_cell = floor(p);
    let frac_p = fract(p);

    // 2D Voronoi cathedral stained-glass facet search (nearest & second-nearest for crisp lead-came edges).
    var d1 = 8.0;
    var d2 = 8.0;
    var best_id = vec2<f32>(0.0, 0.0);
    var best_vec = vec2<f32>(0.0, 0.0);

    for (var j: i32 = -1; j <= 1; j = j + 1) {
        for (var i: i32 = -1; i <= 1; i = i + 1) {
            let nb = vec2<f32>(f32(i), f32(j));
            let cell_id = base_cell + nb;
            let jitter = 0.14 + 0.72 * hash22(cell_id);
            let diff = nb + jitter - frac_p;
            let d = length(diff);
            if d < d1 {
                d2 = d1;
                d1 = d;
                best_id = cell_id;
                best_vec = diff;
            } else if d < d2 {
                d2 = d;
            }
        }
    }

    let edge_dist = d2 - d1;
    let cell_uv = (best_id + vec2<f32>(0.5, 0.5)) / (aspect_vec * cells);
    let cell_rnd = hash22(best_id + vec2<f32>(13.7, 29.1));

    // Radial cathedral wave from origin + directional tilt + per-facet stagger.
    let dir = vec2<f32>(cos(u.angle), sin(u.angle));
    let dx = max(u.origin.x, 1.0 - u.origin.x) * aspect_vec.x;
    let dy = max(u.origin.y, 1.0 - u.origin.y) * aspect_vec.y;
    let max_r = max(length(vec2<f32>(dx, dy)), 0.1);
    let radial = length((cell_uv - u.origin) * aspect_vec) / max_r;
    let tilt = dot(cell_uv - vec2<f32>(0.5), dir) * 0.18 + 0.09;
    let delay = clamp(radial * 0.52 + tilt * 0.20 + cell_rnd.x * 0.22, 0.0, 0.68);
    let local_t = clamp((t - delay) / 0.32, 0.0, 1.0);
    let turn_env = sin(local_t * 3.14159265);

    // Prism refraction vector per facet + chromatic RGB dispersion along the turning glass bevel.
    let facet_normal = normalize(vec2<f32>(cell_rnd.x - 0.5, cell_rnd.y - 0.5) + best_vec * 0.35 + vec2<f32>(1e-4, 0.0));
    let disp = (facet_normal / aspect_vec) * (turn_env * 0.022);
    let ca = (facet_normal / aspect_vec) * (turn_env * 0.0085);

    let from_r = sample_from(in.uv - disp + ca).r;
    let from_g = sample_from(in.uv - disp).g;
    let from_b = sample_from(in.uv - disp - ca).b;
    let from_col = vec3<f32>(from_r, from_g, from_b);

    let to_r = textureSample(to_tex, tex_sampler, clamp(in.uv + disp * 0.55 + ca * 0.7, vec2<f32>(0.0), vec2<f32>(1.0))).r;
    let to_g = textureSample(to_tex, tex_sampler, clamp(in.uv + disp * 0.55, vec2<f32>(0.0), vec2<f32>(1.0))).g;
    let to_b = textureSample(to_tex, tex_sampler, clamp(in.uv + disp * 0.55 - ca * 0.7, vec2<f32>(0.0), vec2<f32>(1.0))).b;
    let to_col = vec3<f32>(to_r, to_g, to_b);

    let reveal = smoothstep(0.18, 0.82, local_t);
    var rgb = mix(from_col, to_col, reveal);

    // Lead-came glass facet border + Cathedral Glass refracted rim glow during active facet turn.
    let border = 1.0 - smoothstep(0.015, 0.075, edge_dist);
    let prism_tint = mix(vec3<f32>(0.24, 0.56, 1.0), vec3<f32>(0.96, 0.74, 0.28), cell_rnd.y);
    rgb = mix(rgb, rgb * 0.65, border * turn_env * 0.55);
    rgb += prism_tint * (border * turn_env * 0.58 + turn_env * 0.07);

    return vec4<f32>(rgb, 1.0);
}
