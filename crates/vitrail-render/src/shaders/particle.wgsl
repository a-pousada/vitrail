struct ParticleUniforms {
    mvp: mat4x4<f32>,
    color_tint: vec4<f32>,
    tex_format: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0)
var<uniform> u_part: ParticleUniforms;

@group(1) @binding(0)
var t_sprite: texture_2d<f32>;
@group(1) @binding(1)
var s_sprite: sampler;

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
    return col;
}

@fragment
fn fs_premul(in: VertexOut) -> @location(0) vec4<f32> {
    let texel = convert_tex0_format(textureSample(t_sprite, s_sprite, in.uv), u_part.tex_format);
    let col = texel * in.color * u_part.color_tint;
    if (col.a < 0.001) {
        discard;
    }
    return vec4<f32>(col.rgb * col.a, col.a);
}
