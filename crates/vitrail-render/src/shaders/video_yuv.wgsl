struct VideoUniforms {
    surface_size: vec2<f32>,
    video_size: vec2<f32>,
    fit_mode: u32,      // 0 = Cover, 1 = Contain, 2 = Stretch
    yuv_mode: u32,      // 0 = NV12 (tex_y + tex_uv), 1 = I420 (tex_y + tex_u + tex_v)
    color_matrix: u32,  // 0 = BT.709, 1 = BT.601
    full_range: u32,    // 0 = Limited (16..235), 1 = Full (0..255)
    target_is_srgb: u32,
    align_x: f32,
    align_y: f32,
    _pad2: u32,
    span_rect: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> u: VideoUniforms;

@group(0) @binding(1)
var tex_y: texture_2d<f32>;

@group(0) @binding(2)
var tex_uv: texture_2d<f32>;

@group(0) @binding(3)
var tex_u: texture_2d<f32>;

@group(0) @binding(4)
var tex_v: texture_2d<f32>;

@group(0) @binding(5)
var linear_sampler: sampler;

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

fn srgb_channel_to_linear(c: f32) -> f32 {
    if (c <= 0.04045) {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

fn map_uv(uv: vec2<f32>) -> vec2<f32> {
    if (u.fit_mode == 2u) {
        return uv;
    }
    let surf_aspect = u.surface_size.x / max(u.surface_size.y, 1.0);
    let vid_aspect = u.video_size.x / max(u.video_size.y, 1.0);
    var scale = vec2<f32>(1.0, 1.0);
    let align = clamp(vec2<f32>(u.align_x, u.align_y), vec2<f32>(0.0), vec2<f32>(1.0));
    if (u.fit_mode == 0u) {
        // Cover: fill surface completely, cropping excess per align_x/align_y.
        if (surf_aspect > vid_aspect) {
            scale = vec2<f32>(1.0, vid_aspect / surf_aspect);
        } else {
            scale = vec2<f32>(surf_aspect / vid_aspect, 1.0);
        }
        return uv * scale + (vec2<f32>(1.0) - scale) * align;
    } else {
        // Contain: fit entire video inside surface with black letterbox/pillarbox.
        if (surf_aspect > vid_aspect) {
            scale = vec2<f32>(surf_aspect / vid_aspect, 1.0);
        } else {
            scale = vec2<f32>(1.0, vid_aspect / surf_aspect);
        }
        return uv * scale - (scale - vec2<f32>(1.0)) * align;
    }
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let span_uv = mix(u.span_rect.xy, u.span_rect.zw, in.uv);
    let uv = map_uv(span_uv);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }

    var y = textureSample(tex_y, linear_sampler, uv).r;
    var cb: f32;
    var cr: f32;
    if (u.yuv_mode == 0u) {
        let uv_sample = textureSample(tex_uv, linear_sampler, uv).rg;
        cb = uv_sample.x;
        cr = uv_sample.y;
    } else {
        cb = textureSample(tex_u, linear_sampler, uv).r;
        cr = textureSample(tex_v, linear_sampler, uv).r;
    }

    if (u.full_range == 0u) {
        y = (y - (16.0 / 255.0)) * (255.0 / 219.0);
        cb = (cb - (128.0 / 255.0)) * (255.0 / 224.0);
        cr = (cr - (128.0 / 255.0)) * (255.0 / 224.0);
    } else {
        cb = cb - 0.5;
        cr = cr - 0.5;
    }

    var rgb: vec3<f32>;
    if (u.color_matrix == 0u) {
        // BT.709
        rgb = vec3<f32>(
            y + 1.5748 * cr,
            y - 0.187324 * cb - 0.468124 * cr,
            y + 1.8556 * cb,
        );
    } else {
        // BT.601
        rgb = vec3<f32>(
            y + 1.402 * cr,
            y - 0.344136 * cb - 0.714136 * cr,
            y + 1.772 * cb,
        );
    }

    rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    if (u.target_is_srgb == 1u) {
        rgb = vec3<f32>(
            srgb_channel_to_linear(rgb.r),
            srgb_channel_to_linear(rgb.g),
            srgb_channel_to_linear(rgb.b),
        );
    }

    return vec4<f32>(rgb, 1.0);
}
