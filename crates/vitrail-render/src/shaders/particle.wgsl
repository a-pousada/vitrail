struct ParticleUniforms {
    mvp: mat4x4<f32>,
    color_tint: vec4<f32>,
    normal_uv_scale: vec2<f32>,
    viewport_size: vec2<f32>,
    tex_format: u32,
    refract_amount: f32,
    overbright: f32,
    _pad1: u32,
};

@group(0) @binding(0)
var<uniform> u_part: ParticleUniforms;

@group(1) @binding(0)
var t_sprite: texture_2d<f32>;
@group(1) @binding(1)
var s_sprite: sampler;

@group(2) @binding(0)
var t_normal: texture_2d<f32>;
@group(2) @binding(1)
var t_scene: texture_2d<f32>;
@group(2) @binding(2)
var s_refract: sampler;

struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) tex_coord: vec2<f32>,
    @location(2) color: vec4<f32>,
};

struct VertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_main(in: VertexIn) -> VertexOut {
    var out: VertexOut;
    out.clip_pos = u_part.mvp * vec4<f32>(in.position, 1.0);
    out.uv = in.tex_coord;
    out.color = in.color;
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
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let texel = convert_tex0_format(textureSample(t_sprite, s_sprite, in.uv), u_part.tex_format);
    let col = texel * in.color * u_part.color_tint;
    if (col.a < 0.001) {
        discard;
    }
    let ob = max(u_part.overbright, 0.0);
    return vec4<f32>(col.rgb * ob, col.a);
}

@fragment
fn fs_premul(in: VertexOut) -> @location(0) vec4<f32> {
    let texel = convert_tex0_format(textureSample(t_sprite, s_sprite, in.uv), u_part.tex_format);
    let col = texel * in.color * u_part.color_tint;
    if (col.a < 0.001) {
        discard;
    }
    let ob = max(u_part.overbright, 0.0);
    return vec4<f32>(col.rgb * ob * col.a, col.a);
}

fn decode_particle_normal(n_raw: vec4<f32>) -> vec2<f32> {
    // Wallpaper Engine normal maps use DXT5nm / AG-swizzled channels (R ~= 1, B ~= 0, X = A, Y = G)
    // or standard tangent-space RG channels.
    if (n_raw.r > 0.95 && n_raw.b < 0.05) {
        return n_raw.ag * 2.0 - vec2<f32>(1.0, 1.0);
    }
    return n_raw.rg * 2.0 - vec2<f32>(1.0, 1.0);
}

@fragment
fn fs_refract(in: VertexOut) -> @location(0) vec4<f32> {
    let albedo = convert_tex0_format(textureSample(t_sprite, s_sprite, in.uv), u_part.tex_format);
    let n_uv = in.uv * u_part.normal_uv_scale;
    let n_xy = decode_particle_normal(textureSample(t_normal, s_refract, n_uv));
    let n_len = length(n_xy);
    // Flat background pixels around the droplet silhouette must remain completely transparent.
    let shape_mask = smoothstep(0.028, 0.095, n_len);
    let base_alpha = albedo.a * in.color.a * u_part.color_tint.a * shape_mask;
    if (base_alpha < 0.002) {
        discard;
    }
    let screen_uv = in.clip_pos.xy / max(u_part.viewport_size, vec2<f32>(1.0, 1.0));
    let refr_scale = clamp(u_part.refract_amount, -2.0, 2.0) * 0.025;
    let refr_uv = clamp(screen_uv + n_xy * refr_scale, vec2<f32>(0.001), vec2<f32>(0.999));
    let bg = textureSample(t_scene, s_refract, refr_uv).rgb;
    let nz = sqrt(max(1.0 - dot(n_xy, n_xy), 0.0));
    let n3 = normalize(vec3<f32>(n_xy, nz));
    let spec = pow(max(dot(n3, normalize(vec3<f32>(-0.35, -0.45, 0.82))), 0.0), 18.0) * 0.20;
    let rim = smoothstep(0.32, 0.85, n_len) * 0.07;
    let tint = albedo.rgb * in.color.rgb * u_part.color_tint.rgb;
    let ob = max(u_part.overbright, 0.0);
    let final_rgb = (bg * tint + vec3<f32>(spec + rim) * tint) * ob;
    return vec4<f32>(final_rgb * base_alpha, base_alpha);
}

@fragment
fn fs_refract_additive(in: VertexOut) -> @location(0) vec4<f32> {
    // Negative LOD bias preserves razor-thin 1-2 texel rain streaks on 768p/1080p monitors.
    let albedo = convert_tex0_format(
        textureSampleBias(t_sprite, s_sprite, in.uv, -1.0),
        u_part.tex_format,
    );
    let n_uv = in.uv * u_part.normal_uv_scale;
    let n_xy = decode_particle_normal(textureSampleBias(t_normal, s_refract, n_uv, -1.0));
    let n_len = length(n_xy);
    // Keep alpha-shaped sprites (e.g. thin rain streaks) intact; only normal-mask fully opaque blank sheets.
    let shape_mask = select(1.0, smoothstep(0.02, 0.08, n_len), albedo.a > 0.99 && n_len < 0.02);
    let base_alpha = albedo.a * in.color.a * u_part.color_tint.a * shape_mask;
    if (base_alpha < 0.002) {
        discard;
    }
    let screen_uv = in.clip_pos.xy / max(u_part.viewport_size, vec2<f32>(1.0, 1.0));
    let refr_scale = clamp(u_part.refract_amount, -2.0, 2.0) * 0.025;
    let refr_uv = clamp(screen_uv + n_xy * refr_scale, vec2<f32>(0.001), vec2<f32>(0.999));
    let bg = textureSample(t_scene, s_refract, refr_uv).rgb;
    let tint = albedo.rgb * in.color.rgb * u_part.color_tint.rgb;
    let ob = max(u_part.overbright, 0.0);
    let final_rgb = (bg * 0.85 + vec3<f32>(0.22)) * tint * ob;
    return vec4<f32>(final_rgb * base_alpha, base_alpha);
}
