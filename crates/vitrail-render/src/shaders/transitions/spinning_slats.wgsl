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
    let slat_count = 12.0;

    // Rotate slat axis gently with angle (0 deg = vertical Venetian slats, 90 deg = horizontal).
    let ca = cos(u.angle);
    let sa = sin(u.angle);
    let centered = in.uv - vec2<f32>(0.5, 0.5);
    let rot = vec2<f32>(centered.x * ca + centered.y * sa, -centered.x * sa + centered.y * ca);
    let max_span = 0.5 * (abs(ca) + abs(sa));
    let axis = (rot.x / max(max_span, 1e-4)) * 0.5 + 0.5;

    let slat_pos = axis * slat_count;
    let slat_idx = clamp(floor(slat_pos), 0.0, slat_count - 1.0);
    let local_x = fract(slat_pos) - 0.5; // -0.5..0.5 across slat width

    let delay = (slat_idx / max(slat_count - 1.0, 1.0)) * 0.44;
    let local_t = clamp((t - delay) / 0.56, 0.0, 1.0);

    // 3D slat rotation angle theta in [0, pi].
    let theta = local_t * 3.14159265;
    let cos_t = cos(theta);
    let sin_t = sin(theta);
    let abs_cos = abs(cos_t);

    // Subtle perspective foreshortening: slat narrows smoothly toward edge-on at theta = pi/2.
    let persp_scale = max(abs_cos, 0.035);
    let mapped_x = local_x / persp_scale;
    let inside_slat = abs(mapped_x) <= 0.5;

    // Reconstruct UV along the rotated slat axis.
    let delta_axis = (mapped_x - local_x) / slat_count * (2.0 * max_span);
    let shift_uv = vec2<f32>(ca, sa) * delta_axis;
    let src_uv = clamp(in.uv + shift_uv, vec2<f32>(0.0), vec2<f32>(1.0));

    let a_sample = sample_from(src_uv).rgb;
    let b_sample = textureSample(to_tex, tex_sampler, src_uv).rgb;
    let bg_col = textureSample(to_tex, tex_sampler, in.uv).rgb * 0.22;

    let front_face = cos_t >= 0.0;
    var face_col = select(b_sample, a_sample, front_face);

    // Directional studio lighting + crisp specular highlight along turning bevel.
    let shade = 0.58 + 0.42 * abs_cos;
    let rim = (1.0 - smoothstep(0.36, 0.50, abs(mapped_x))) * sin_t * 0.16;
    face_col = face_col * shade + vec3<f32>(0.70, 0.82, 1.0) * rim;

    let rgb = select(bg_col, face_col, inside_slat);
    return vec4<f32>(rgb, 1.0);
}
