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

fn hash11(x: f32) -> f32 {
    return fract(sin(x * 127.1 + u.seed * 53.7) * 43758.5453);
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
    let env = sin(t * 3.14159265);
    let step_t = floor(u.raw_progress * 18.0);

    // Multi-frequency horizontal glitch bands.
    let coarse_band = floor(in.uv.y * 16.0);
    let fine_band = floor(in.uv.y * 64.0);
    let r_coarse = hash11(coarse_band + step_t * 3.13);
    let r_fine = hash11(fine_band + step_t * 7.41);

    let trigger = step(0.45, r_coarse);
    let shear = ((r_coarse - 0.5) * 0.12 * trigger + (r_fine - 0.5) * 0.025) * env;
    let ca = (0.014 * env) * (0.4 + 0.6 * r_fine);

    let uv_base = vec2<f32>(fract(in.uv.x + shear + 1.0), in.uv.y);
    let uv_r = vec2<f32>(clamp(uv_base.x + ca, 0.0, 1.0), uv_base.y);
    let uv_b = vec2<f32>(clamp(uv_base.x - ca, 0.0, 1.0), uv_base.y);

    let a_rgb = vec3<f32>(
        sample_from(uv_r).r,
        sample_from(uv_base).g,
        sample_from(uv_b).b,
    );
    let b_rgb = vec3<f32>(
        textureSample(to_tex, tex_sampler, uv_r).r,
        textureSample(to_tex, tex_sampler, uv_base).g,
        textureSample(to_tex, tex_sampler, uv_b).b,
    );

    // Band-wise digital cut threshold across progress.
    let band_thresh = hash11(coarse_band * 1.93 + 5.7) * 0.55 + hash11(fine_band * 2.11) * 0.20;
    let cut = smoothstep(band_thresh - 0.06, band_thresh + 0.18, t);

    var rgb = mix(a_rgb, b_rgb, cut);
    let scanline = 1.0 - (sin(in.uv.y * u.resolution.y * 1.5) * 0.5 + 0.5) * 0.10 * env;
    rgb *= scanline;
    return vec4<f32>(rgb, 1.0);
}
