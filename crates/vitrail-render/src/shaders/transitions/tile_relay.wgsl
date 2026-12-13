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

fn hash21(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7)) + u.seed * 23.17) * 43758.5453);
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
    let rows = 5.0;
    let cols = max(floor(rows * max(u.aspect, 0.5) + 0.5), 4.0);
    let grid = vec2<f32>(cols, rows);

    let cell = floor(in.uv * grid);
    let local = fract(in.uv * grid); // 0..1 inside tile
    let tile_center = (cell + vec2<f32>(0.5, 0.5)) / grid;

    // Staggered wave radiating from origin combined with subtle per-tile jitter.
    let aspect_vec = vec2<f32>(max(u.aspect, 0.1), 1.0);
    let dx = max(u.origin.x, 1.0 - u.origin.x) * aspect_vec.x;
    let dy = max(u.origin.y, 1.0 - u.origin.y) * aspect_vec.y;
    let max_r = max(length(vec2<f32>(dx, dy)), 0.1);
    let wave = length((tile_center - u.origin) * aspect_vec) / max_r;
    let rnd = hash21(cell);

    let delay = clamp(wave * 0.50 + rnd * 0.12, 0.0, 0.62);
    let local_t = clamp((t - delay) / 0.38, 0.0, 1.0);
    let smooth_t = local_t * local_t * (3.0 - 2.0 * local_t);
    let turn_env = sin(local_t * 3.14159265);

    // Relay slide direction alternating per checkerboard parity for crisp studio choreography.
    let base_dir = vec2<f32>(cos(u.angle), sin(u.angle));
    let parity = select(-1.0, 1.0, ((i32(cell.x) + i32(cell.y)) & 1) == 0);
    let slide_dir = base_dir * parity;

    // Tile smoothly slides & expands in; outgoing tile slightly recedes.
    let in_offset = slide_dir * ((1.0 - smooth_t) / grid) * 0.65;
    let out_offset = -slide_dir * (smooth_t / grid) * 0.35;

    let from_col = sample_from(in.uv + out_offset).rgb;
    let to_col = textureSample(to_tex, tex_sampler, clamp(in.uv + in_offset, vec2<f32>(0.0), vec2<f32>(1.0))).rgb;

    // Expanding geometric tile crop window.
    let box_dist = max(abs(local.x - 0.5), abs(local.y - 0.5)) * 2.0;
    let crop_mask = 1.0 - smoothstep(smooth_t - 0.08, smooth_t + 0.02, box_dist);

    var rgb = mix(from_col, to_col, crop_mask);
    // Subtle crisp tile frame highlight while the tile is mid-relay.
    let frame_edge = smoothstep(0.84, 0.96, box_dist) * turn_env;
    rgb += vec3<f32>(0.55, 0.72, 0.98) * (frame_edge * 0.16);
    return vec4<f32>(rgb, 1.0);
}
