// Clean-room BC3 (DXT5) GPU compute encoder in pure WGSL (AGPL-3.0).
// Encodes RGBA8Unorm source textures into 16-byte BC3 blocks (4:1 VRAM savings)
// with clamp-to-edge padding for non-multiple-of-4 dimensions.

struct Bc3Params {
    src_w: u32,
    src_h: u32,
    blocks_x: u32,
    blocks_y: u32,
    row_stride_blocks: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0) var<uniform> params: Bc3Params;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var<storage, read_write> out_blocks: array<vec4<u32>>;

fn rgb_to_565(c: vec3<f32>) -> u32 {
    let r = u32(clamp(round(c.r * 31.0), 0.0, 31.0));
    let g = u32(clamp(round(c.g * 63.0), 0.0, 63.0));
    let b = u32(clamp(round(c.b * 31.0), 0.0, 31.0));
    return (r << 11u) | (g << 5u) | b;
}

fn expand_565(c: u32) -> vec3<f32> {
    let r = f32((c >> 11u) & 31u) / 31.0;
    let g = f32((c >> 5u) & 63u) / 63.0;
    let b = f32(c & 31u) / 31.0;
    return vec3<f32>(r, g, b);
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let bx = gid.x;
    let by = gid.y;
    if bx >= params.blocks_x || by >= params.blocks_y {
        return;
    }

    let max_x = i32(params.src_w) - 1;
    let max_y = i32(params.src_h) - 1;

    var px: array<vec4<f32>, 16>;
    var min_a = 1.0;
    var max_a = 0.0;
    var min_rgb = vec3<f32>(1.0);
    var max_rgb = vec3<f32>(0.0);
    var min_rgb_any = vec3<f32>(1.0);
    var max_rgb_any = vec3<f32>(0.0);
    var has_opaque = false;

    for (var py: u32 = 0u; py < 4u; py = py + 1u) {
        let sy = min(i32(by * 4u + py), max_y);
        for (var px_x: u32 = 0u; px_x < 4u; px_x = px_x + 1u) {
            let sx = min(i32(bx * 4u + px_x), max_x);
            let idx = py * 4u + px_x;
            let c = textureLoad(src_tex, vec2<i32>(sx, sy), 0);
            px[idx] = c;
            min_a = min(min_a, c.a);
            max_a = max(max_a, c.a);
            min_rgb_any = min(min_rgb_any, c.rgb);
            max_rgb_any = max(max_rgb_any, c.rgb);
            if c.a > (1.0 / 255.0) {
                min_rgb = min(min_rgb, c.rgb);
                max_rgb = max(max_rgb, c.rgb);
                has_opaque = true;
            }
        }
    }

    if !has_opaque {
        min_rgb = min_rgb_any;
        max_rgb = max_rgb_any;
    }

    // --- 1. BC3 Alpha Block (64 bits: a0, a1 + 16 x 3-bit indices) ---
    let a0_u = u32(clamp(round(max_a * 255.0), 0.0, 255.0));
    let a1_u = u32(clamp(round(min_a * 255.0), 0.0, 255.0));
    var a_lo: u32 = a0_u | (a1_u << 8u);
    var a_hi: u32 = 0u;

    if a0_u > a1_u {
        let a0_f = f32(a0_u);
        let a1_f = f32(a1_u);
        var apal: array<f32, 8>;
        apal[0] = a0_f;
        apal[1] = a1_f;
        apal[2] = (6.0 * a0_f + 1.0 * a1_f) / 7.0;
        apal[3] = (5.0 * a0_f + 2.0 * a1_f) / 7.0;
        apal[4] = (4.0 * a0_f + 3.0 * a1_f) / 7.0;
        apal[5] = (3.0 * a0_f + 4.0 * a1_f) / 7.0;
        apal[6] = (2.0 * a0_f + 5.0 * a1_f) / 7.0;
        apal[7] = (1.0 * a0_f + 6.0 * a1_f) / 7.0;

        for (var i: u32 = 0u; i < 16u; i = i + 1u) {
            let av = px[i].a * 255.0;
            var best_idx: u32 = 0u;
            var best_err: f32 = abs(av - apal[0]);
            for (var k: u32 = 1u; k < 8u; k = k + 1u) {
                let err = abs(av - apal[k]);
                if err < best_err {
                    best_err = err;
                    best_idx = k;
                }
            }
            let bit_pos = 16u + i * 3u;
            if bit_pos < 32u {
                a_lo = a_lo | (best_idx << bit_pos);
                if bit_pos + 3u > 32u {
                    a_hi = a_hi | (best_idx >> (32u - bit_pos));
                }
            } else {
                a_hi = a_hi | (best_idx << (bit_pos - 32u));
            }
        }
    }

    // --- 2. BC3 Color Block (64 bits: RGB565 c0, c1 + 16 x 2-bit indices) ---
    let inset = (max_rgb - min_rgb) * (1.0 / 16.0);
    let hi_rgb = clamp(max_rgb - inset, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo_rgb = clamp(min_rgb + inset, vec3<f32>(0.0), vec3<f32>(1.0));

    var c0 = rgb_to_565(hi_rgb);
    var c1 = rgb_to_565(lo_rgb);
    if c0 < c1 {
        let tmp = c0;
        c0 = c1;
        c1 = tmp;
    }

    let c_endpoints = c0 | (c1 << 16u);
    var c_indices: u32 = 0u;

    if c0 != c1 {
        let p0 = expand_565(c0);
        let p1 = expand_565(c1);
        var cpal: array<vec3<f32>, 4>;
        cpal[0] = p0;
        cpal[1] = p1;
        cpal[2] = (2.0 * p0 + p1) / 3.0;
        cpal[3] = (p0 + 2.0 * p1) / 3.0;

        for (var i: u32 = 0u; i < 16u; i = i + 1u) {
            let rgb = px[i].rgb;
            var best_idx: u32 = 0u;
            let d0 = rgb - cpal[0];
            var best_err = dot(d0, d0);
            for (var k: u32 = 1u; k < 4u; k = k + 1u) {
                let dk = rgb - cpal[k];
                let err = dot(dk, dk);
                if err < best_err {
                    best_err = err;
                    best_idx = k;
                }
            }
            c_indices = c_indices | (best_idx << (i * 2u));
        }
    }

    out_blocks[by * params.row_stride_blocks + bx] = vec4<u32>(a_lo, a_hi, c_endpoints, c_indices);
}
