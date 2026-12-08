struct QuadUniforms {
    mvp: mat4x4<f32>,
    uv_rect: vec4<f32>, // (u_offset, v_offset, u_scale, v_scale)
    color_alpha: vec4<f32>,
    tex_format: u32,    // 0 = RGBA, 1 = RG88 (rrrg), 2 = R8 (1,1,1,r)
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

@group(0) @binding(0) var<uniform> quad_u: QuadUniforms;
@group(0) @binding(1) var quad_tex: texture_2d<f32>;
@group(0) @binding(2) var quad_samp: sampler;

struct QuadVertexIn {
    @location(0) position: vec3<f32>,
    @location(1) tex_coord: vec2<f32>,
}

struct QuadVertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_quad(in: QuadVertexIn) -> QuadVertexOut {
    var out: QuadVertexOut;
    out.clip_pos = quad_u.mvp * vec4<f32>(in.position, 1.0);
    out.uv = quad_u.uv_rect.xy + in.tex_coord * quad_u.uv_rect.zw;
    return out;
}

fn convert_tex0_format(t: vec4<f32>, fmt: u32) -> vec4<f32> {
    if (fmt == 1u) {
        return vec4<f32>(t.r, t.r, t.r, t.g);
    }
    if (fmt == 2u) {
        return vec4<f32>(1.0, 1.0, 1.0, t.r);
    }
    return t;
}

@fragment
fn fs_quad(in: QuadVertexOut) -> @location(0) vec4<f32> {
    let texel = convert_tex0_format(textureSample(quad_tex, quad_samp, in.uv), quad_u.tex_format);
    return vec4<f32>(texel.rgb * quad_u.color_alpha.rgb, texel.a * quad_u.color_alpha.a);
}

@fragment
fn fs_quad_premul(in: QuadVertexOut) -> @location(0) vec4<f32> {
    let texel = convert_tex0_format(textureSample(quad_tex, quad_samp, in.uv), quad_u.tex_format);
    let a = texel.a * quad_u.color_alpha.a;
    return vec4<f32>(texel.rgb * quad_u.color_alpha.rgb * a, a);
}

struct PresentUniforms {
    surface_size: vec2<f32>,
    scene_size: vec2<f32>,
    fit_mode: u32,
    target_is_srgb: u32,
    align_x: f32,
    align_y: f32,
    bloom_strength: f32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
    span_rect: vec4<f32>,
}

@group(0) @binding(0) var<uniform> present_u: PresentUniforms;
@group(0) @binding(1) var present_tex: texture_2d<f32>;
@group(0) @binding(2) var present_samp: sampler;
@group(0) @binding(3) var bloom_tex: texture_2d<f32>;

struct BloomUniforms {
    texel_size: vec2<f32>,
    direction: vec2<f32>,
    threshold: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
}

@group(0) @binding(0) var<uniform> bloom_u: BloomUniforms;
@group(0) @binding(1) var bloom_src: texture_2d<f32>;
@group(0) @binding(2) var bloom_samp: sampler;

struct PresentOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

fn srgb_to_linear_channel(c: f32) -> f32 {
    if (c <= 0.04045) {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

@vertex
fn vs_present(@builtin(vertex_index) vid: u32) -> PresentOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(3.0, 1.0),
        vec2<f32>(-1.0, 1.0),
    );
    var uv = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 2.0),
        vec2<f32>(2.0, 0.0),
        vec2<f32>(0.0, 0.0),
    );
    var out: PresentOut;
    out.clip_pos = vec4<f32>(pos[vid], 0.0, 1.0);
    out.uv = uv[vid];
    return out;
}

@fragment
fn fs_present(in: PresentOut) -> @location(0) vec4<f32> {
    let surf_aspect = max(present_u.surface_size.x, 1.0) / max(present_u.surface_size.y, 1.0);
    let scene_aspect = max(present_u.scene_size.x, 1.0) / max(present_u.scene_size.y, 1.0);

    let align = clamp(vec2<f32>(present_u.align_x, present_u.align_y), vec2<f32>(0.0), vec2<f32>(1.0));
    var uv = mix(present_u.span_rect.xy, present_u.span_rect.zw, in.uv);
    if (present_u.fit_mode == 0u) {
        // Cover: preserve aspect ratio and fill the entire monitor per align_x/align_y.
        if (surf_aspect > scene_aspect) {
            let scale = scene_aspect / surf_aspect;
            uv.y = uv.y * scale + (1.0 - scale) * align.y;
        } else {
            let scale = surf_aspect / scene_aspect;
            uv.x = uv.x * scale + (1.0 - scale) * align.x;
        }
    } else if (present_u.fit_mode == 1u) {
        // Contain: show the entire scene without cropping, letterboxing excess margins.
        if (surf_aspect > scene_aspect) {
            let scale = surf_aspect / scene_aspect;
            uv.x = uv.x * scale - (scale - 1.0) * align.x;
        } else {
            let scale = scene_aspect / surf_aspect;
            uv.y = uv.y * scale - (scale - 1.0) * align.y;
        }
        if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
            return vec4<f32>(0.0, 0.0, 0.0, 1.0);
        }
    }
    // fit_mode == 2u (Stretch) uses raw in.uv directly.

    let clamped_uv = clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let sample = textureSample(present_tex, present_samp, clamped_uv);
    var rgb = max(sample.rgb, vec3<f32>(0.0));
    if (present_u.bloom_strength > 0.0) {
        let bloom = textureSample(bloom_tex, present_samp, clamped_uv).rgb;
        rgb = rgb + max(bloom, vec3<f32>(0.0)) * present_u.bloom_strength;
    }
    let peak = max(rgb.r, max(rgb.g, rgb.b));
    if (peak > 1.0) {
        rgb = rgb / (1.0 + (peak - 1.0) * 0.35);
    }
    rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    if (present_u.target_is_srgb != 0u) {
        rgb = vec3<f32>(
            srgb_to_linear_channel(rgb.r),
            srgb_to_linear_channel(rgb.g),
            srgb_to_linear_channel(rgb.b),
        );
    }
    return vec4<f32>(rgb, 1.0);
}

@fragment
fn fs_bloom_extract(in: PresentOut) -> @location(0) vec4<f32> {
    let c = max(textureSample(bloom_src, bloom_samp, in.uv).rgb, vec3<f32>(0.0));
    let luma = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    let excess = max(luma - bloom_u.threshold, 0.0);
    let scale = excess / max(luma, 1e-4);
    return vec4<f32>(c * min(scale, 1.0), 1.0);
}

@fragment
fn fs_bloom_blur(in: PresentOut) -> @location(0) vec4<f32> {
    let step_uv = bloom_u.texel_size * bloom_u.direction;
    var sum = textureSample(bloom_src, bloom_samp, in.uv).rgb * 0.227027;
    sum = sum + textureSample(bloom_src, bloom_samp, in.uv + step_uv * 1.384615).rgb * 0.316216;
    sum = sum + textureSample(bloom_src, bloom_samp, in.uv - step_uv * 1.384615).rgb * 0.316216;
    sum = sum + textureSample(bloom_src, bloom_samp, in.uv + step_uv * 3.230769).rgb * 0.070270;
    sum = sum + textureSample(bloom_src, bloom_samp, in.uv - step_uv * 3.230769).rgb * 0.070270;
    return vec4<f32>(sum, 1.0);
}
