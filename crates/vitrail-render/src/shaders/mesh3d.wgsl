struct Mesh3DUniforms {
    mvp: mat4x4<f32>,
    model: mat4x4<f32>,
    color_alpha: vec4<f32>,
};

struct GpuLight3D {
    pos_kind: vec4<f32>,
    dir_radius: vec4<f32>,
    color_intensity: vec4<f32>,
    cone_shadow: vec4<f32>,
};

struct LightingV1Uniforms {
    ambient_pad: vec4<f32>,
    skylight_pad: vec4<f32>,
    fog_color_start: vec4<f32>,
    eye_fog_end: vec4<f32>,
    light_count: vec4<u32>,
    lights: array<GpuLight3D, 4>,
};

@group(0) @binding(0) var<uniform> mesh_u: Mesh3DUniforms;
@group(0) @binding(1) var<uniform> light_u: LightingV1Uniforms;
@group(0) @binding(2) var albedo_tex: texture_2d<f32>;
@group(0) @binding(3) var albedo_samp: sampler;

struct MeshVertexIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tex_coord: vec2<f32>,
};

struct MeshVertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

@vertex
fn vs_mesh3d(in: MeshVertexIn) -> MeshVertexOut {
    var out: MeshVertexOut;
    let wp = mesh_u.model * vec4<f32>(in.position, 1.0);
    out.clip_pos = mesh_u.mvp * vec4<f32>(in.position, 1.0);
    out.world_pos = wp.xyz;
    out.world_normal = normalize((mesh_u.model * vec4<f32>(in.normal, 0.0)).xyz);
    out.uv = in.tex_coord;
    return out;
}

@fragment
fn fs_mesh3d(in: MeshVertexOut) -> @location(0) vec4<f32> {
    let texel = textureSample(albedo_tex, albedo_samp, in.uv);
    let albedo = texel.rgb * mesh_u.color_alpha.rgb;
    let alpha = texel.a * mesh_u.color_alpha.a;

    let n = normalize(in.world_normal);
    let hemi = clamp(n.y * 0.5 + 0.5, 0.0, 1.0);
    var lit = albedo * mix(light_u.ambient_pad.rgb, light_u.skylight_pad.rgb, hemi);

    let count = min(light_u.light_count.x, 4u);
    for (var i = 0u; i < count; i = i + 1u) {
        let l = light_u.lights[i];
        let kind = i32(round(l.pos_kind.w));
        var l_dir = vec3<f32>(0.0, 1.0, 0.0);
        var atten = 1.0;
        if (kind == 2) {
            l_dir = normalize(-l.dir_radius.xyz);
        } else {
            let delta = l.pos_kind.xyz - in.world_pos;
            let dist = max(length(delta), 0.0001);
            l_dir = delta / dist;
            let radius = max(l.dir_radius.w, 1.0);
            let f = 1.0 - clamp(dist / radius, 0.0, 1.0);
            atten = f * f;
        }
        let ndotl = max(dot(n, l_dir), 0.0);
        lit = lit + albedo * l.color_intensity.rgb * (ndotl * atten * l.color_intensity.w);
    }

    let fog_start = light_u.fog_color_start.w;
    let fog_end = light_u.eye_fog_end.w;
    if (fog_end > fog_start) {
        let dist = length(in.world_pos - light_u.eye_fog_end.xyz);
        let fog_f = clamp((dist - fog_start) / (fog_end - fog_start), 0.0, 1.0);
        lit = mix(lit, light_u.fog_color_start.rgb, fog_f);
    }

    return vec4<f32>(lit, alpha);
}
