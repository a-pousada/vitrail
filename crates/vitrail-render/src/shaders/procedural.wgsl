struct Uniforms {
    resolution: vec2<f32>,
    time: f32,
    preset_id: u32,
    pointer: vec2<f32>,
    parallax_strength: f32,
    intensity: f32,
    primary_color: vec4<f32>,
    accent_color: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> u: Uniforms;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var out: VsOut;
    let x = f32((idx << 1u) & 2u);
    let y = f32(idx & 2u);
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

fn hash2(p: vec2<f32>) -> vec2<f32> {
    let k = vec2<f32>(127.1, 311.7);
    let q = vec2<f32>(dot(p, k), dot(p, vec2<f32>(269.5, 183.3)));
    return fract(sin(q) * 43758.5453123);
}

fn noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u2 = f * f * (3.0 - 2.0 * f);
    let a = hash2(i + vec2<f32>(0.0, 0.0)).x;
    let b = hash2(i + vec2<f32>(1.0, 0.0)).x;
    let c = hash2(i + vec2<f32>(0.0, 1.0)).x;
    let d = hash2(i + vec2<f32>(1.0, 1.0)).x;
    return mix(mix(a, b, u2.x), mix(c, d, u2.x), u2.y);
}

fn fbm(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var v = 0.0;
    var amp = 0.5;
    let rot = mat2x2<f32>(0.80, -0.60, 0.60, 0.80);
    for (var i = 0; i < 4; i = i + 1) {
        v = v + amp * noise(p);
        p = rot * p * 2.03 + vec2<f32>(11.7, 5.3);
        amp = amp * 0.5;
    }
    return v;
}

fn stained_glass(uv: vec2<f32>, aspect: f32, parallax: vec2<f32>) -> vec3<f32> {
    let p = vec2<f32>((uv.x - 0.5) * aspect, uv.y - 0.5) * 5.2 + parallax * 0.45;
    let n = floor(p);
    let f = fract(p);

    var min_d1 = 8.0;
    var min_d2 = 8.0;
    var cell_id = vec2<f32>(0.0, 0.0);

    for (var j = -1; j <= 1; j = j + 1) {
        for (var i = -1; i <= 1; i = i + 1) {
            let g = vec2<f32>(f32(i), f32(j));
            let rnd = hash2(n + g);
            let offset = 0.5 + 0.36 * sin(u.time * 0.45 + 6.28318 * rnd);
            let r = g + offset - f;
            let d = dot(r, r);
            if (d < min_d1) {
                min_d2 = min_d1;
                min_d1 = d;
                cell_id = rnd;
            } else if (d < min_d2) {
                min_d2 = d;
            }
        }
    }

    let edge = sqrt(min_d2) - sqrt(min_d1);
    let lead = smoothstep(0.025, 0.085, edge);
    let bevel = smoothstep(0.085, 0.24, edge);

    let wave = 0.5 + 0.5 * sin(cell_id.x * 6.2831 + u.time * 0.35 + uv.x * 2.4 - uv.y * 1.6);
    let glass_tint = mix(u.primary_color.rgb, u.accent_color.rgb, clamp(wave * 0.85 + cell_id.y * 0.25, 0.0, 1.0));

    let light_pos = vec2<f32>(0.5, 0.42) + parallax * 0.25;
    let dist_light = length((uv - light_pos) * vec2<f32>(aspect, 1.0));
    let glow = exp(-dist_light * 1.65) * 0.85 * u.intensity;

    let caustic = 0.72 + 0.38 * fbm(p * 1.25 + vec2<f32>(u.time * 0.12, -u.time * 0.09));
    let pane = glass_tint * (0.34 + 0.66 * bevel) * caustic + (u.accent_color.rgb * 0.35 + vec3<f32>(0.18)) * glow;
    let lead_col = vec3<f32>(0.03, 0.035, 0.05);
    return mix(lead_col, pane, lead);
}

fn fluid_aurora(uv: vec2<f32>, aspect: f32, parallax: vec2<f32>) -> vec3<f32> {
    let p = vec2<f32>((uv.x - 0.5) * aspect, uv.y - 0.5) * 2.2 + parallax * 0.35;
    let t = u.time * 0.22;
    let q = vec2<f32>(fbm(p + vec2<f32>(t, 0.0)), fbm(p + vec2<f32>(5.2, -t * 0.8)));
    let r = vec2<f32>(fbm(p + 2.4 * q + vec2<f32>(1.7, 9.2 + t * 0.6)), fbm(p + 2.4 * q + vec2<f32>(8.3 - t * 0.4, 2.8)));
    let f = fbm(p + 2.1 * r);

    let bg = vec3<f32>(0.02, 0.03, 0.06);
    let mid = mix(u.primary_color.rgb, u.accent_color.rgb, clamp(r.x * 1.15, 0.0, 1.0));
    let ribbon = smoothstep(0.28, 0.85, f) * u.intensity;
    let highlight = pow(clamp(f * r.y * 1.5, 0.0, 1.0), 3.0) * 0.7;
    return bg + mid * ribbon * 0.9 + (u.accent_color.rgb + vec3<f32>(0.25)) * highlight;
}

fn minimal_gradient(uv: vec2<f32>, aspect: f32, parallax: vec2<f32>) -> vec3<f32> {
    let shifted = uv + parallax * 0.14;
    let angle = 0.25 * sin(u.time * 0.2);
    let diag = clamp(shifted.x * cos(angle) + shifted.y * sin(angle) + 0.12 * sin(u.time * 0.18), 0.0, 1.0);
    let radial = exp(-length((shifted - vec2<f32>(0.5, 0.45)) * vec2<f32>(aspect, 1.0)) * 1.4);
    let base = mix(u.primary_color.rgb * 0.28, u.primary_color.rgb * 0.72, diag);
    return base + u.accent_color.rgb * radial * 0.48 * u.intensity;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let aspect = u.resolution.x / max(u.resolution.y, 1.0);
    let parallax = (u.pointer - vec2<f32>(0.5, 0.5)) * u.parallax_strength;

    var col: vec3<f32>;
    if (u.preset_id == 0u) {
        col = stained_glass(in.uv, aspect, parallax);
    } else if (u.preset_id == 1u) {
        col = fluid_aurora(in.uv, aspect, parallax);
    } else {
        col = minimal_gradient(in.uv, aspect, parallax);
    }

    // Subtle filmic tone map + triangular dither to prevent 8-bit banding.
    col = col / (col + vec3<f32>(0.85));
    let dither = (hash2(in.pos.xy + fract(u.time)).x - 0.5) / 255.0;
    return vec4<f32>(clamp(col + vec3<f32>(dither), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
