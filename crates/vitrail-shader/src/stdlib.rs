//! 100% original clean-room AGPL-3.0 fallback stdlib for standard Wallpaper Engine
//! shader include contracts. Used when local Wallpaper Engine base assets are absent
//! (standalone mode / headless CI).

pub const GLSL_PREAMBLE: &str = r#"
#define GLSL 1
#define HLSL 0
#define highp
#define mediump
#define lowp
#define half float
#define half2 vec2
#define half3 vec3
#define half4 vec4
#define float2 vec2
#define float3 vec3
#define float4 vec4
#define float2x2 mat2
#define float3x3 mat3
#define float4x4 mat4

#ifndef CAST2
#define CAST2(x) vec2(x)
#endif
#ifndef CAST3
#define CAST3(x) vec3(x)
#endif
#ifndef CAST4
#define CAST4(x) vec4(x)
#endif
#ifndef CAST3X3
#define CAST3X3(x) mat3(x)
#endif
#ifndef CAST4X4
#define CAST4X4(x) mat4(x)
#endif

#ifndef texSample2D
#define texSample2D(s, uv) texture(s, (uv).xy)
#endif
#ifndef texSample2DLod
#define texSample2DLod(s, uv, lod) textureLod(s, (uv).xy, lod)
#endif
#ifndef texSample2DCompare
#define texSample2DCompare(s, uv, cmp) texture(s, (uv).xy).r
#endif

// Mixed-type GLSL/HLSL compatibility overloads for naga::front::glsl
vec2 max(float a, vec2 b) { return max(vec2(a), b); }
vec3 max(float a, vec3 b) { return max(vec3(a), b); }
vec4 max(float a, vec4 b) { return max(vec4(a), b); }
vec2 max(int a, vec2 b) { return max(vec2(float(a)), b); }
vec3 max(int a, vec3 b) { return max(vec3(float(a)), b); }
vec4 max(int a, vec4 b) { return max(vec4(float(a)), b); }
vec2 max(vec2 a, int b) { return max(a, vec2(float(b))); }
vec3 max(vec3 a, int b) { return max(a, vec3(float(b))); }
vec4 max(vec4 a, int b) { return max(a, vec4(float(b))); }

vec2 min(float a, vec2 b) { return min(vec2(a), b); }
vec3 min(float a, vec3 b) { return min(vec3(a), b); }
vec4 min(float a, vec4 b) { return min(vec4(a), b); }
vec2 min(int a, vec2 b) { return min(vec2(float(a)), b); }
vec3 min(int a, vec3 b) { return min(vec3(float(a)), b); }
vec4 min(int a, vec4 b) { return min(vec4(float(a)), b); }
vec2 min(vec2 a, int b) { return min(a, vec2(float(b))); }
vec3 min(vec3 a, int b) { return min(a, vec3(float(b))); }
vec4 min(vec4 a, int b) { return min(a, vec4(float(b))); }

vec2 pow(vec2 x, float y) { return pow(x, vec2(y)); }
vec3 pow(vec3 x, float y) { return pow(x, vec3(y)); }
vec4 pow(vec4 x, float y) { return pow(x, vec4(y)); }

vec3 mix(vec4 a, vec3 b, float t) { return mix(a.rgb, b, t); }
vec3 mix(vec3 a, vec4 b, float t) { return mix(a, b.rgb, t); }
vec3 mix(vec4 a, vec3 b, vec3 t) { return mix(a.rgb, b, t); }
vec3 mix(vec3 a, vec4 b, vec3 t) { return mix(a, b.rgb, t); }
vec2 mix(vec4 a, vec2 b, float t) { return mix(a.xy, b, t); }
vec2 mix(vec2 a, vec4 b, float t) { return mix(a, b.xy, t); }
vec2 mix(vec3 a, vec2 b, float t) { return mix(a.xy, b, t); }
vec2 mix(vec2 a, vec3 b, float t) { return mix(a, b.xy, t); }
vec2 mix(float a, vec2 b, float t) { return mix(vec2(a), b, t); }
vec3 mix(float a, vec3 b, float t) { return mix(vec3(a), b, t); }
vec4 mix(float a, vec4 b, float t) { return mix(vec4(a), b, t); }
vec2 mix(vec2 a, float b, float t) { return mix(a, vec2(b), t); }
vec3 mix(vec3 a, float b, float t) { return mix(a, vec3(b), t); }
vec4 mix(vec4 a, float b, float t) { return mix(a, vec4(b), t); }

// Clean-room hemisphere + directional Lambert/Blinn-Phong fallback for LightingV1
vec3 _vitrail_lighting_v1(vec3 normal, vec3 worldPos, vec3 viewDir) {
    vec3 n = normalize(normal);
    float hemi = clamp(n.y * 0.5 + 0.5, 0.0, 1.0);
    vec3 ambient = mix(vec3(0.22), vec3(0.35), hemi);
    vec3 lightDir = normalize(vec3(0.35, 0.75, 0.55));
    float ndotl = max(dot(n, lightDir), 0.0);
    vec3 halfVec = normalize(lightDir + normalize(viewDir));
    float spec = pow(max(dot(n, halfVec), 0.0), 24.0) * 0.18;
    return ambient + vec3(ndotl * 0.65 + spec);
}
vec3 PerformLighting_V1(vec3 normal, vec3 worldPos, vec3 viewDir) {
    return _vitrail_lighting_v1(normal, worldPos, viewDir);
}
vec3 PerformLighting_V1(vec3 normal, vec3 worldPos) {
    return _vitrail_lighting_v1(normal, worldPos, vec3(0.0, 0.0, 1.0));
}
vec3 PerformLighting_V1(vec3 normal, vec3 worldPos, vec3 viewDir, float shadow) {
    return _vitrail_lighting_v1(normal, worldPos, viewDir) * clamp(shadow, 0.0, 1.0);
}
vec3 PerformLighting_V1(vec3 normal, vec3 worldPos, vec3 viewDir, vec3 albedo, float shadow) {
    return albedo * _vitrail_lighting_v1(normal, worldPos, viewDir) * clamp(shadow, 0.0, 1.0);
}
vec3 PerformLighting_V1(vec3 normal, vec3 worldPos, vec3 viewDir, vec3 albedo, float roughness, float metallic) {
    return albedo * _vitrail_lighting_v1(normal, worldPos, viewDir);
}

float frac(float x) { return fract(x); }
vec2 frac(vec2 x) { return fract(x); }
vec3 frac(vec3 x) { return fract(x); }
vec4 frac(vec4 x) { return fract(x); }

float fmod(float x, float y) { return mod(x, y); }
vec2 fmod(vec2 x, vec2 y) { return mod(x, y); }
vec2 fmod(vec2 x, float y) { return mod(x, y); }
vec3 fmod(vec3 x, vec3 y) { return mod(x, y); }
vec3 fmod(vec3 x, float y) { return mod(x, y); }
vec4 fmod(vec4 x, vec4 y) { return mod(x, y); }
vec4 fmod(vec4 x, float y) { return mod(x, y); }

float saturate(float x) { return clamp(x, 0.0, 1.0); }
vec2 saturate(vec2 x) { return clamp(x, vec2(0.0), vec2(1.0)); }
vec3 saturate(vec3 x) { return clamp(x, vec3(0.0), vec3(1.0)); }
vec4 saturate(vec4 x) { return clamp(x, vec4(0.0), vec4(1.0)); }

float lerp(float a, float b, float t) { return mix(a, b, t); }
vec2 lerp(vec2 a, vec2 b, float t) { return mix(a, b, t); }
vec3 lerp(vec3 a, vec3 b, float t) { return mix(a, b, t); }
vec4 lerp(vec4 a, vec4 b, float t) { return mix(a, b, t); }
vec2 lerp(vec2 a, vec2 b, vec2 t) { return mix(a, b, t); }
vec3 lerp(vec3 a, vec3 b, vec3 t) { return mix(a, b, t); }
vec4 lerp(vec4 a, vec4 b, vec4 t) { return mix(a, b, t); }

float atan2(float y, float x) { return atan(y, x); }
vec2 atan2(vec2 y, vec2 x) { return atan(y, x); }

float ddx(float x) { return dFdx(x); }
vec2 ddx(vec2 x) { return dFdx(x); }
vec3 ddx(vec3 x) { return dFdx(x); }
float ddy(float x) { return dFdy(x); }
vec2 ddy(vec2 x) { return dFdy(x); }
vec3 ddy(vec3 x) { return dFdy(x); }

float mul(float a, float b) { return a * b; }
vec2 mul(vec2 a, vec2 b) { return a * b; }
vec3 mul(vec3 a, vec3 b) { return a * b; }
vec4 mul(vec4 a, vec4 b) { return a * b; }
vec2 mul(vec2 v, mat2 m) { return m * v; }
vec2 mul(mat2 m, vec2 v) { return m * v; }
mat2 mul(mat2 a, mat2 b) { return a * b; }
vec3 mul(vec3 v, mat3 m) { return m * v; }
vec3 mul(mat3 m, vec3 v) { return m * v; }
mat3 mul(mat3 a, mat3 b) { return a * b; }
vec4 mul(vec4 v, mat4 m) { return m * v; }
vec4 mul(mat4 m, vec4 v) { return m * v; }
mat4 mul(mat4 a, mat4 b) { return a * b; }
"#;

const CLEAN_COMMON_H: &str = r#"
#ifndef M_PI
#define M_PI 3.14159265358979323846
#endif
#ifndef M_PI_2
#define M_PI_2 6.28318530717958647692
#endif
#ifndef M_2_PI
#define M_2_PI 6.28318530717958647692
#endif

float greyscale(vec3 c) {
    return dot(c, vec3(0.299, 0.587, 0.114));
}

vec2 rotateVec2(vec2 v, float a) {
    float s = sin(a);
    float c = cos(a);
    return vec2(v.x * c - v.y * s, v.x * s + v.y * c);
}

vec3 rgb2hsv(vec3 c) {
    vec4 K = vec4(0.0, -1.0 / 3.0, 2.0 / 3.0, -1.0);
    vec4 p = mix(vec4(c.bg, K.wz), vec4(c.gb, K.xy), step(c.b, c.g));
    vec4 q = mix(vec4(p.xyw, c.r), vec4(c.r, p.yzx), step(p.x, c.r));
    float d = q.x - min(q.w, q.y);
    float e = 1.0e-10;
    return vec3(abs(q.z + (q.w - q.y) / (6.0 * d + e)), d / (q.x + e), q.x);
}

vec3 hsv2rgb(vec3 c) {
    vec4 K = vec4(1.0, 2.0 / 3.0, 1.0 / 3.0, 3.0);
    vec3 p = abs(fract(c.xxx + K.xyz) * 6.0 - K.www);
    return c.z * mix(K.xxx, clamp(p - K.xxx, 0.0, 1.0), c.y);
}
"#;

const CLEAN_BLENDING_H: &str = r#"
vec3 _vitrail_blend_overlay(vec3 b, vec3 f) {
    return mix(2.0 * b * f, 1.0 - 2.0 * (1.0 - b) * (1.0 - f), step(vec3(0.5), b));
}

vec3 _vitrail_blend_softlight(vec3 b, vec3 f) {
    return mix(2.0 * b * f + b * b * (1.0 - 2.0 * f),
               sqrt(max(b, vec3(0.0))) * (2.0 * f - 1.0) + 2.0 * b * (1.0 - f),
               step(vec3(0.5), f));
}

vec3 ApplyBlending(int mode, vec3 bg, vec3 fg, float opacity) {
    vec3 res = fg;
    if (mode == 1) { res = min(bg, fg); }
    else if (mode == 2) { res = bg * fg; }
    else if (mode == 3) { res = 1.0 - clamp((1.0 - bg) / max(fg, vec3(0.0001)), 0.0, 1.0); }
    else if (mode == 4) { res = clamp(bg + fg - 1.0, 0.0, 1.0); }
    else if (mode == 6) { res = max(bg, fg); }
    else if (mode == 7) { res = 1.0 - (1.0 - bg) * (1.0 - fg); }
    else if (mode == 8) { res = clamp(bg / max(1.0 - fg, vec3(0.0001)), 0.0, 1.0); }
    else if (mode == 9 || mode == 31 || mode == 32) { res = clamp(bg + fg, 0.0, 1.0); }
    else if (mode == 11) { res = _vitrail_blend_overlay(bg, fg); }
    else if (mode == 12) { res = _vitrail_blend_softlight(bg, fg); }
    else if (mode == 13) { res = _vitrail_blend_overlay(fg, bg); }
    else if (mode == 18) { res = abs(bg - fg); }
    else if (mode == 19) { res = bg + fg - 2.0 * bg * fg; }
    else if (mode == 20) { res = clamp(bg - fg, 0.0, 1.0); }
    else if (mode == 21) { res = clamp(bg / max(fg, vec3(0.0001)), 0.0, 1.0); }
    return mix(bg, res, opacity);
}

#define BlendNormal 0
#define BlendDarken 1
#define BlendMultiply 2
#define BlendColorBurn 3
#define BlendLinearBurn 4
#define BlendLighten 6
#define BlendScreen 7
#define BlendColorDodge 8
#define BlendLinearDodge 9
#define BlendOverlay 11
#define BlendSoftLight 12
#define BlendHardLight 13
#define BlendDifference 18
#define BlendExclusion 19
#define BlendSubtract 20
#define BlendDivide 21

vec3 BlendOpacity(vec3 bg, vec3 fg, float opacity) {
    return mix(bg, fg, clamp(opacity, 0.0, 1.0));
}

vec3 BlendOpacity(vec3 bg, vec3 fg, int mode, float opacity) {
    return ApplyBlending(mode, bg, fg, clamp(opacity, 0.0, 1.0));
}

vec3 RGBToHSL(vec3 c) {
    float maxC = max(c.r, max(c.g, c.b));
    float minC = min(c.r, min(c.g, c.b));
    float l = 0.5 * (maxC + minC);
    float d = maxC - minC;
    if (d < 1e-6) {
        return vec3(0.0, 0.0, l);
    }
    float s = (l > 0.5) ? (d / max(2.0 - maxC - minC, 1e-6)) : (d / max(maxC + minC, 1e-6));
    float h = 0.0;
    if (maxC == c.r) {
        h = (c.g - c.b) / d + (c.g < c.b ? 6.0 : 0.0);
    } else if (maxC == c.g) {
        h = (c.b - c.r) / d + 2.0;
    } else {
        h = (c.r - c.g) / d + 4.0;
    }
    return vec3(h / 6.0, s, l);
}

float _vitrail_hue2rgb(float p, float q, float t) {
    float tt = fract(t);
    if (tt < 1.0 / 6.0) return p + (q - p) * 6.0 * tt;
    if (tt < 0.5) return q;
    if (tt < 2.0 / 3.0) return p + (q - p) * (2.0 / 3.0 - tt) * 6.0;
    return p;
}

vec3 HSLToRGB(vec3 hsl) {
    if (hsl.y < 1e-6) {
        return vec3(hsl.z);
    }
    float q = (hsl.z < 0.5) ? (hsl.z * (1.0 + hsl.y)) : (hsl.z + hsl.y - hsl.z * hsl.y);
    float p = 2.0 * hsl.z - q;
    return vec3(
        _vitrail_hue2rgb(p, q, hsl.x + 1.0 / 3.0),
        _vitrail_hue2rgb(p, q, hsl.x),
        _vitrail_hue2rgb(p, q, hsl.x - 1.0 / 3.0)
    );
}

vec3 ContrastSaturationBrightness(vec3 color, float brt, float sat, float con) {
    vec3 brtColor = color * brt;
    float luma = dot(brtColor, vec3(0.2125, 0.7154, 0.0721));
    vec3 satColor = mix(vec3(luma), brtColor, sat);
    return mix(vec3(0.5), satColor, con);
}
"#;

const CLEAN_BLENDING_POSTLUDE_H: &str = r#"
#ifndef VITRAIL_APPLY_BLENDING_VEC_OVERLOADS
#define VITRAIL_APPLY_BLENDING_VEC_OVERLOADS 1
vec3 ApplyBlending(int mode, vec3 bg, vec3 fg, vec2 opacity) {
    return ApplyBlending(mode, bg, fg, opacity.x);
}
vec3 ApplyBlending(int mode, vec3 bg, vec3 fg, vec3 opacity) {
    return ApplyBlending(mode, bg, fg, opacity.x);
}
vec3 ApplyBlending(int mode, vec3 bg, vec3 fg, vec4 opacity) {
    return ApplyBlending(mode, bg, fg, opacity.x);
}
#endif
"#;

const CLEAN_FRAGMENT_H: &str = r#"
float ConvertSampleR8(vec4 sampleVal) { return sampleVal.r; }
vec2 ConvertSampleRG88(vec4 sampleVal) { return sampleVal.rg; }
vec3 DecompressNormal(vec4 normalSample) {
    vec2 xy = normalSample.xy * 2.0 - 1.0;
    float z = sqrt(clamp(1.0 - dot(xy, xy), 0.0, 1.0));
    return vec3(xy, z);
}
"#;

const CLEAN_VERTEX_H: &str = r#"
vec2 ComputeScreenUV(vec4 clipPos) {
    return (clipPos.xy / max(clipPos.w, 0.0001)) * 0.5 + 0.5;
}
"#;

const CLEAN_FOLIAGE_H: &str = r#"
vec2 ComputeFoliageOffset(vec2 uv, float time, float speed, float strength, float phase) {
    float sway = sin(time * speed + phase + uv.y * 4.0) * strength;
    return vec2(sway, 0.0);
}
"#;

pub fn clean_room_include_postlude(name: &str) -> Option<&'static str> {
    let clean = name
        .trim()
        .trim_matches('"')
        .replace('\\', "/")
        .to_ascii_lowercase();
    let leaf = clean.rsplit('/').next().unwrap_or(&clean);
    match leaf {
        "common_blending.h" => Some(CLEAN_BLENDING_POSTLUDE_H),
        _ => None,
    }
}

pub fn clean_room_include(name: &str) -> Option<&'static str> {
    let clean = name
        .trim()
        .trim_matches('"')
        .replace('\\', "/")
        .to_ascii_lowercase();
    let leaf = clean.rsplit('/').next().unwrap_or(&clean);
    match leaf {
        "common.h" => Some(CLEAN_COMMON_H),
        "common_blending.h" => Some(CLEAN_BLENDING_H),
        "common_fragment.h" => Some(CLEAN_FRAGMENT_H),
        "common_vertex.h" => Some(CLEAN_VERTEX_H),
        "common_foliage.h" => Some(CLEAN_FOLIAGE_H),
        "common_blur.h" => Some(CLEAN_BLUR_H),
        "common_fog.h" => Some(CLEAN_FOG_H),
        "common_composite.h" => Some(CLEAN_COMPOSITE_H),
        "common_perspective.h" => Some(CLEAN_PERSPECTIVE_H),
        "common_pbr.h" => Some(CLEAN_PBR_H),
        "common_pbr_2.h" => Some(CLEAN_PBR_2_H),
        "common_particles.h" => Some(CLEAN_PARTICLES_H),
        _ => None,
    }
}

const CLEAN_BLUR_H: &str = r#"
float GaussianWeight(float x, float sigma) {
    float s = max(sigma, 0.0001);
    return exp(-0.5 * (x * x) / (s * s));
}

#define blur3a(uv, stepUv) ( \
    texSample2D(g_Texture0, (uv) - (stepUv).xy) * 0.25 + \
    texSample2D(g_Texture0, (uv)) * 0.50 + \
    texSample2D(g_Texture0, (uv) + (stepUv).xy) * 0.25 \
)

#define blur7a(uv, stepUv) ( \
    texSample2D(g_Texture0, (uv)) * 0.227027 + \
    (texSample2D(g_Texture0, (uv) + (stepUv).xy) + texSample2D(g_Texture0, (uv) - (stepUv).xy)) * 0.1945946 + \
    (texSample2D(g_Texture0, (uv) + (stepUv).xy * 2.0) + texSample2D(g_Texture0, (uv) - (stepUv).xy * 2.0)) * 0.1216216 + \
    (texSample2D(g_Texture0, (uv) + (stepUv).xy * 3.0) + texSample2D(g_Texture0, (uv) - (stepUv).xy * 3.0)) * 0.054054 \
)

#define blur13a(uv, stepUv) ( \
    texSample2D(g_Texture0, (uv)) * 0.196482 + \
    (texSample2D(g_Texture0, (uv) + (stepUv).xy) + texSample2D(g_Texture0, (uv) - (stepUv).xy)) * 0.176032 + \
    (texSample2D(g_Texture0, (uv) + (stepUv).xy * 2.0) + texSample2D(g_Texture0, (uv) - (stepUv).xy * 2.0)) * 0.120985 + \
    (texSample2D(g_Texture0, (uv) + (stepUv).xy * 3.0) + texSample2D(g_Texture0, (uv) - (stepUv).xy * 3.0)) * 0.064759 + \
    (texSample2D(g_Texture0, (uv) + (stepUv).xy * 4.0) + texSample2D(g_Texture0, (uv) - (stepUv).xy * 4.0)) * 0.026995 + \
    (texSample2D(g_Texture0, (uv) + (stepUv).xy * 5.0) + texSample2D(g_Texture0, (uv) - (stepUv).xy * 5.0)) * 0.008764 + \
    (texSample2D(g_Texture0, (uv) + (stepUv).xy * 6.0) + texSample2D(g_Texture0, (uv) - (stepUv).xy * 6.0)) * 0.002216 \
)

#define blurRadial13a(uv, stepUv) blur13a((uv), (stepUv))
"#;

const CLEAN_FOG_H: &str = r#"
float ComputeFogFactor(float dist, float startDist, float endDist) {
    return clamp((dist - startDist) / max(endDist - startDist, 0.0001), 0.0, 1.0);
}
vec3 ApplyFog(vec3 baseColor, vec3 fogColor, float factor) {
    return mix(baseColor, fogColor, clamp(factor, 0.0, 1.0));
}
"#;

const CLEAN_COMPOSITE_H: &str = r#"
vec2 ApplyCompositeOffset(vec2 uv, vec4 rect) {
    return rect.xy + uv * rect.zw;
}

vec4 ClampCompositeUV(vec2 uv, vec4 bounds) {
    vec2 clamped = clamp(uv, bounds.xy, bounds.zw);
    return vec4(clamped, step(bounds.xy, uv) * step(uv, bounds.zw));
}
"#;

const CLEAN_PERSPECTIVE_H: &str = r#"
// Maps unit square (0,0)-(1,1) to arbitrary convex quad defined by
// p01 = (x0, y0, x1, y1), p23 = (x2, y2, x3, y3) via 3x3 projective homography.
mat3 squareToQuad(vec4 p01, vec4 p23) {
    vec2 p0 = p01.xy;
    vec2 p1 = p01.zw;
    vec2 p2 = p23.xy;
    vec2 p3 = p23.zw;
    vec2 d1 = p1 - p2;
    vec2 d2 = p3 - p2;
    vec2 sum = p0 - p1 + p2 - p3;
    float denom = d1.x * d2.y - d2.x * d1.y;
    float denomSafe = abs(denom) < 1e-6 ? 1e-6 : denom;
    float g = (sum.x * d2.y - d2.x * sum.y) / denomSafe;
    float h = (d1.x * sum.y - sum.x * d1.y) / denomSafe;
    float a = p1.x - p0.x + g * p1.x;
    float b = p3.x - p0.x + h * p3.x;
    float c = p0.x;
    float d = p1.y - p0.y + g * p1.y;
    float e = p3.y - p0.y + h * p3.y;
    float f = p0.y;
    return mat3(
        vec3(a, d, g),
        vec3(b, e, h),
        vec3(c, f, 1.0)
    );
}

mat3 quadToSquare(vec4 p01, vec4 p23) {
    return inverse(squareToQuad(p01, p23));
}
"#;

const CLEAN_PARTICLES_H: &str = r#"
vec2 ComputeParticleSpriteUV(vec2 uv, vec4 frameRect) {
    return frameRect.xy + uv * frameRect.zw;
}

float ComputeParticleSoftFade(float sceneDepth, float particleDepth, float softness) {
    return clamp((sceneDepth - particleDepth) * max(softness, 0.0001), 0.0, 1.0);
}
"#;

const CLEAN_PBR_H: &str = r#"
vec3 FresnelSchlick(float cosTheta, vec3 f0) {
    return f0 + (vec3(1.0) - f0) * pow(clamp(1.0 - cosTheta, 0.0, 1.0), 5.0);
}

float DistributionGGX(vec3 n, vec3 h, float roughness) {
    float a = roughness * roughness;
    float a2 = a * a;
    float nDotH = max(dot(n, h), 0.0);
    float denom = (nDotH * nDotH * (a2 - 1.0) + 1.0);
    return a2 / max(3.14159265 * denom * denom, 1e-6);
}

float GeometrySchlickGGX(float nDotV, float roughness) {
    float r = roughness + 1.0;
    float k = (r * r) / 8.0;
    return nDotV / max(nDotV * (1.0 - k) + k, 1e-6);
}

float GeometrySmith(vec3 n, vec3 v, vec3 l, float roughness) {
    return GeometrySchlickGGX(max(dot(n, v), 0.0), roughness)
         * GeometrySchlickGGX(max(dot(n, l), 0.0), roughness);
}
"#;

const CLEAN_PBR_2_H: &str = r#"
vec3 ComputePBRSpecular(vec3 n, vec3 v, vec3 l, vec3 f0, float roughness) {
    vec3 h = normalize(v + l);
    float ndf = DistributionGGX(n, h, roughness);
    float g = GeometrySmith(n, v, l, roughness);
    vec3 f = FresnelSchlick(max(dot(h, v), 0.0), f0);
    float denom = max(4.0 * max(dot(n, v), 0.0) * max(dot(n, l), 0.0), 0.001);
    return (ndf * g * f) / denom;
}

vec3 ApplyDepthFog(vec3 color, vec3 fogColor, float dist, float fogStart, float fogEnd) {
    float f = clamp((dist - fogStart) / max(fogEnd - fogStart, 0.0001), 0.0, 1.0);
    return mix(color, fogColor, f);
}

float ComputeShadowAttenuation(float depthSample, float fragDepth, float bias) {
    return (fragDepth - bias <= depthSample) ? 1.0 : 0.25;
}
"#;
