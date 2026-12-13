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
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7)) + u.seed * 37.0) * 43758.5453);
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

fn fbm(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var acc = 0.0;
    var amp = 0.5;
    for (var i: i32 = 0; i < 4; i = i + 1) {
        acc += amp * value_noise(p);
        p = p * 2.03 + vec2<f32>(17.1, 9.7);
        amp *= 0.5;
    }
    return acc;
}

fn luma(rgb: vec3<f32>) -> f32 {
    return dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn sample_from(uv: vec2<f32>) -> vec4<f32> {
    let c = textureSample(from_tex, tex_sampler, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)));
    if u.preview_tint > 0.5 {
        let l = luma(c.rgb);
        let tint = vec3<f32>(0.08, 0.14, 0.28) + vec3<f32>(l * 0.42, l * 0.48, l * 0.62);
        return vec4<f32>(mix(c.rgb, tint, 0.72), 1.0);
    }
    return c;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let t = clamp(u.progress, 0.0, 1.0);
    let texel = vec2<f32>(1.0, 1.0) / max(u.resolution, vec2<f32>(1.0, 1.0));
    let a = sample_from(in.uv);
    let b = textureSample(to_tex, tex_sampler, in.uv);

    // Lightweight Sobel edge magnitude on destination luminance for hand-sketched ink contours.
    let tl = luma(textureSample(to_tex, tex_sampler, clamp(in.uv + vec2<f32>(-texel.x, -texel.y), vec2<f32>(0.0), vec2<f32>(1.0))).rgb);
    let tc = luma(textureSample(to_tex, tex_sampler, clamp(in.uv + vec2<f32>(0.0, -texel.y), vec2<f32>(0.0), vec2<f32>(1.0))).rgb);
    let tr = luma(textureSample(to_tex, tex_sampler, clamp(in.uv + vec2<f32>(texel.x, -texel.y), vec2<f32>(0.0), vec2<f32>(1.0))).rgb);
    let ml = luma(textureSample(to_tex, tex_sampler, clamp(in.uv + vec2<f32>(-texel.x, 0.0), vec2<f32>(0.0), vec2<f32>(1.0))).rgb);
    let mr = luma(textureSample(to_tex, tex_sampler, clamp(in.uv + vec2<f32>(texel.x, 0.0), vec2<f32>(0.0), vec2<f32>(1.0))).rgb);
    let bl = luma(textureSample(to_tex, tex_sampler, clamp(in.uv + vec2<f32>(-texel.x, texel.y), vec2<f32>(0.0), vec2<f32>(1.0))).rgb);
    let bc = luma(textureSample(to_tex, tex_sampler, clamp(in.uv + vec2<f32>(0.0, texel.y), vec2<f32>(0.0), vec2<f32>(1.0))).rgb);
    let br = luma(textureSample(to_tex, tex_sampler, clamp(in.uv + vec2<f32>(texel.x, texel.y), vec2<f32>(0.0), vec2<f32>(1.0))).rgb);

    let gx = -tl - 2.0 * ml - bl + tr + 2.0 * mr + br;
    let gy = -tl - 2.0 * tc - tr + bl + 2.0 * bc + br;
    let edge = clamp(length(vec2<f32>(gx, gy)) * 2.2, 0.0, 1.0);

    // Organic ink wash field expanding from origin with FBM paper-grain bleed.
    let aspect_vec = vec2<f32>(max(u.aspect, 0.1), 1.0);
    let dx = max(u.origin.x, 1.0 - u.origin.x) * aspect_vec.x;
    let dy = max(u.origin.y, 1.0 - u.origin.y) * aspect_vec.y;
    let max_r = max(length(vec2<f32>(dx, dy)), 0.1);
    let dist = length((in.uv - u.origin) * aspect_vec) / max_r;
    let n = fbm(in.uv * aspect_vec * 5.2);

    // Luminance-guided ink spread: darker contours & edges sketch in first, then watercolor wash fills.
    let ink_field = dist * 0.58 + n * 0.34 + (1.0 - luma(b.rgb)) * 0.08;
    let sketch_front = mix(-0.12, 1.15, smoothstep(0.0, 0.72, t));
    let fill_front = mix(-0.14, 1.14, smoothstep(0.14, 1.0, t));

    let sketch_mask = (1.0 - smoothstep(-0.10, 0.10, ink_field - sketch_front)) * edge;
    let fill_mask = 1.0 - smoothstep(-0.07, 0.07, ink_field - fill_front);
    let wet_rim = exp(-pow((ink_field - fill_front) / 0.045, 2.0)) * sin(t * 3.14159265);

    // Sketch ink lines in deep sumi ink (or crisp chalk on very dark scenes) before fill arrives.
    let ink_col = select(vec3<f32>(0.05, 0.06, 0.09), vec3<f32>(0.88, 0.90, 0.96), luma(a.rgb) < 0.22);
    let sketched = mix(a.rgb, ink_col, sketch_mask * (1.0 - fill_mask) * 0.85);
    var rgb = mix(sketched, b.rgb, fill_mask);
    rgb = mix(rgb, rgb * 0.62, wet_rim * 0.45);
    return vec4<f32>(rgb, 1.0);
}
