pub mod cache;
mod naga_fixup;
pub mod preprocess;
pub mod rewrite;
pub mod stdlib;

use naga::ShaderStage;
use naga::back::wgsl::{self, WriterFlags};
use naga::front::glsl::{Frontend, Options};
use naga::valid::{Capabilities, ValidationFlags, Validator};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use thiserror::Error;

pub use rewrite::{ShaderReflection, TextureBinding, UniformField, UniformGlslType};

#[derive(Debug, Error)]
pub enum ShaderCompileError {
    #[error("GLSL parse error in {stage}: {message}")]
    GlslParse {
        stage: &'static str,
        message: String,
    },
    #[error("Naga validation error in {stage}: {message}")]
    Validation {
        stage: &'static str,
        message: String,
    },
    #[error("WGSL codegen error in {stage}: {message}")]
    WgslEmit {
        stage: &'static str,
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledShaderProgram {
    pub vert_wgsl: String,
    pub frag_wgsl: String,
    pub reflection: ShaderReflection,
}

fn compile_glsl_stage_to_wgsl(
    glsl: &str,
    stage: ShaderStage,
    stage_name: &'static str,
) -> Result<String, ShaderCompileError> {
    let mut frontend = Frontend::default();
    let mut module = frontend
        .parse(&Options::from(stage), glsl)
        .map_err(|errors| {
            let msg = errors
                .errors
                .iter()
                .take(3)
                .map(|e| {
                    let loc = e.meta.to_range().map(|r| {
                        let start = r.start.min(glsl.len());
                        let line_start = glsl[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
                        let line_end = glsl[start..]
                            .find('\n')
                            .map(|i| start + i)
                            .unwrap_or(glsl.len());
                        glsl[line_start..line_end].trim()
                    });
                    match loc {
                        Some(snippet) => format!("{:?} near `{snippet}`", e.kind),
                        None => format!("{:?}", e.kind),
                    }
                })
                .collect::<Vec<_>>()
                .join("; ");
            ShaderCompileError::GlslParse {
                stage: stage_name,
                message: msg,
            }
        })?;

    naga_fixup::normalize_hlsl_ir(&mut module);

    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .map_err(|err| ShaderCompileError::Validation {
            stage: stage_name,
            message: err.emit_to_string(glsl),
        })?;

    wgsl::write_string(&module, &info, WriterFlags::empty()).map_err(|err| {
        ShaderCompileError::WgslEmit {
            stage: stage_name,
            message: err.to_string(),
        }
    })
}

/// Compiles a Wallpaper Engine `(vert, frag)` shader pair + `[COMBO]` map into validated
/// WebGPU WGSL modules with unified `std140` reflection metadata, optionally caching by BLAKE3.
pub fn compile_we_shader_pair<F>(
    vert_src: &str,
    frag_src: &str,
    combos: &BTreeMap<String, i32>,
    include_loader: &F,
    cache_dir: Option<&Path>,
) -> Result<CompiledShaderProgram, ShaderCompileError>
where
    F: Fn(&str) -> Option<String>,
{
    let pre_vert = preprocess::preprocess_shader(vert_src, combos, include_loader);
    let pre_frag = preprocess::preprocess_shader(frag_src, combos, include_loader);

    let key = cache::compute_cache_key(&pre_vert.code, &pre_frag.code, &pre_frag.effective_combos);
    if let Some(dir) = cache_dir
        && let Some(cached) = cache::load_cached(dir, &key)
    {
        return Ok(cached);
    }

    let rewritten = rewrite::rewrite_pair_to_glsl450(&pre_vert, &pre_frag);
    let vert_wgsl =
        compile_glsl_stage_to_wgsl(&rewritten.vert_glsl450, ShaderStage::Vertex, "vertex")?;
    let frag_wgsl =
        compile_glsl_stage_to_wgsl(&rewritten.frag_glsl450, ShaderStage::Fragment, "fragment")?;

    let program = CompiledShaderProgram {
        vert_wgsl,
        frag_wgsl,
        reflection: rewritten.reflection,
    };

    if let Some(dir) = cache_dir {
        cache::store_cached(dir, &key, &program);
    }

    Ok(program)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiles_synthetic_we_shader_with_combos_includes_and_hlslisms() {
        let vert = r#"
#include "common_vertex.h"
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
    gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
    v_TexCoord = a_TexCoord;
}
"#;
        let frag = r#"
// [COMBO] {"material":"Blend","combo":"BLENDMODE","type":"options","default":7}
#include "common.h"
#include "common_blending.h"
uniform sampler2D g_Texture0;
uniform float g_Time;
uniform float g_Strength; // {"material":"strength","default":0.5}
varying vec2 v_TexCoord;
void main() {
    vec2 uv = frac(v_TexCoord + vec2(sin(g_Time) * 0.01, 0.0));
    vec4 tex = texSample2D(g_Texture0, uv);
    vec3 col = ApplyBlending(BLENDMODE, tex.rgb, CAST3(saturate(g_Strength)), 0.5);
    gl_FragColor = vec4(col, tex.a);
}
"#;
        let compiled = compile_we_shader_pair(vert, frag, &BTreeMap::new(), &|_| None, None)
            .expect("compile synthetic WE shader to WGSL");

        assert!(compiled.vert_wgsl.contains("@vertex"));
        assert!(compiled.frag_wgsl.contains("@fragment"));
        assert_eq!(compiled.reflection.textures.len(), 1);
        assert_eq!(compiled.reflection.textures[0].slot, 0);
        assert!(
            compiled
                .reflection
                .uniforms
                .iter()
                .any(|u| u.name == "g_Strength")
        );
    }

    #[test]
    fn compiles_mixed_type_overloads_vec4_uv_and_bool_uniform() {
        let vert = r#"
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
    gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
    v_TexCoord = a_TexCoord;
}
"#;
        let frag = r#"
uniform sampler2D g_Texture0;
uniform bool u_Invert;
uniform float u_Gamma;
varying vec2 v_TexCoord;
void main() {
    vec4 uv4 = vec4(v_TexCoord, 0.0, 1.0);
    vec4 albedo = texSample2D(g_Texture0, uv4);
    vec3 clamped = max(0, albedo.rgb);
    vec3 blended = mix(albedo, clamped, 0.5);
    vec3 gamma = pow(max(vec3(0.0001), blended), 2.2 / max(u_Gamma, 0.1));
    if (u_Invert) {
        gamma = vec3(1.0) - gamma;
    }
    gl_FragColor = vec4(gamma, albedo.a);
}
"#;
        let compiled = compile_we_shader_pair(vert, frag, &BTreeMap::new(), &|_| None, None)
            .expect("compile mixed-type GLSL/HLSL compatibility shader");
        assert!(compiled.frag_wgsl.contains("@fragment"));
        assert!(
            compiled
                .reflection
                .uniforms
                .iter()
                .any(|u| u.name == "u_Invert" && u.ty == UniformGlslType::Bool)
        );
    }

    #[test]
    fn compiles_hlsl_bool_mul_and_vec_to_float_truncation() {
        let vert = r#"
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
    gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
    v_TexCoord = a_TexCoord;
}
"#;
        let frag = r#"
uniform sampler2D g_Texture0;
uniform vec2 g_PointerPosition;
uniform float u_Speed;
varying vec2 v_TexCoord;
void main() {
    vec4 albedo = texSample2D(g_Texture0, v_TexCoord);
    float d = albedo.r;
    d *= (d < 0.6) * 6.0;
    d = clamp(0, 0.15, d);
    float ptr = g_PointerPosition.xy * u_Speed;
    albedo.rgb /= 2 + 2 + 2.0;
    gl_FragColor = vec4(vec3(d + ptr) + albedo.rgb, albedo.a);
}
"#;
        let compiled = compile_we_shader_pair(vert, frag, &BTreeMap::new(), &|_| None, None)
            .expect("compile HLSL bool*float and vec2->float shader");
        assert!(compiled.frag_wgsl.contains("@fragment"));
    }

    #[test]
    fn compiles_hlsl_local_init_splat_vec_binary_truncation_and_vec_blend_opacity() {
        let vert = r#"
uniform mat4 g_ModelViewProjectionMatrix;
uniform vec2 g_Scale;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec4 v_PointerUV;
varying vec2 v_TexCoord;
void main() {
    gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
    v_PointerUV = vec4(a_TexCoord, 0.0, 1.0);
    vec2 da = v_PointerUV * g_Scale * 0.001;
    v_TexCoord = a_TexCoord + da;
}
"#;
        let frag = r#"
#include "common.h"
#include "common_blending.h"
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
vec2 helper(vec2 uv) {
    vec2 radial = 0.0, bias = 0.5;
    return uv + radial + bias;
}
void main() {
    vec4 scene = texSample2D(g_Texture0, helper(v_TexCoord));
    vec2 waveCoord = v_TexCoord;
    vec3 outCol = ApplyBlending(0, scene.rgb, vec3(1.0), 0.5 * waveCoord);
    gl_FragColor = vec4(outCol, scene.a);
}
"#;
        let compiled = compile_we_shader_pair(vert, frag, &BTreeMap::new(), &|_| None, None)
            .expect("compile HLSL local init splat, vec4*vec2, and vec2 blend opacity");
        assert!(compiled.vert_wgsl.contains("@vertex"));
        assert!(compiled.frag_wgsl.contains("@fragment"));
    }

    #[test]
    fn compiles_varying_array_with_matched_locations_for_godrays() {
        let vert = r#"
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
varying vec2 v_BlurTexCoords[7];
void main() {
    gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
    v_TexCoord = a_TexCoord;
    v_BlurTexCoords[0] = a_TexCoord;
}
"#;
        let frag = r#"
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
varying vec2 v_BlurTexCoords[7];
void main() {
    vec4 c = texSample2D(g_Texture0, v_TexCoord) * 0.5;
    for (int i = 0; i < 7; ++i) {
        c += texSample2D(g_Texture0, v_BlurTexCoords[i]) * 0.07;
    }
    gl_FragColor = c;
}
"#;
        let compiled = compile_we_shader_pair(vert, frag, &BTreeMap::new(), &|_| None, None)
            .expect("compile godrays-style varying array shader");
        assert!(compiled.vert_wgsl.contains("@location(0)"));
        assert!(compiled.vert_wgsl.contains("@location(6)"));
        assert!(compiled.frag_wgsl.contains("@location(0)"));
        assert!(compiled.frag_wgsl.contains("@location(6)"));
    }

    #[test]
    fn normalizes_numeric_if_return_coercion_bool_add_and_float_array_index() {
        let vert = r#"
#include "common_perspective.h"
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
    mat3 h = squareToQuad(vec4(0.0, 0.0, 1.0, 0.0), vec4(1.0, 1.0, 0.0, 1.0));
    gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
    v_TexCoord = (h * vec3(a_TexCoord, 1.0)).xy;
}
"#;
        let frag = r#"
#include "common.h"
#include "common_blending.h"
#include "common_composite.h"
#include "common_particles.h"
#include "common_pbr.h"
#include "common_pbr_2.h"
uniform sampler2D g_Texture0;
uniform float g_Threshold;
varying vec2 v_TexCoord;

float get_periodic_scale(float x) {
    if (x) {
        return 0;
    }
    return x;
}

void main() {
    float arr[4];
    arr[0] = 0.25;
    arr[1] = 0.50;
    arr[2] = 0.75;
    arr[3] = 1.00;
    float idx = 1.0;
    float picked = arr[idx];
    float mixed = 0.5 + (g_Threshold > 0.2);
    vec2 uv = rotateVec2(ApplyCompositeOffset(v_TexCoord, vec4(0.0, 0.0, 1.0, 1.0)), 0.1);
    vec4 tex = texSample2D(g_Texture0, uv);
    vec3 col = mix(0.0, tex.rgb, saturate(picked * mixed * get_periodic_scale(g_Threshold)));
    vec3 hsl = RGBToHSL(col);
    col = HSLToRGB(hsl);
    col = ContrastSaturationBrightness(col, 1.0, 1.1, 1.0);
    col += ComputePBRSpecular(vec3(0.0, 0.0, 1.0), vec3(0.0, 0.0, 1.0), vec3(0.0, 0.0, 1.0), vec3(0.04), 0.5);
    gl_FragColor = vec4(col, tex.a);
}
"#;
        let compiled = compile_we_shader_pair(vert, frag, &BTreeMap::new(), &|_| None, None)
            .expect("compile shader with numeric if, int->float return, float+bool, float index, and clean-room stdlib");
        assert!(compiled.vert_wgsl.contains("@vertex"));
        assert!(compiled.frag_wgsl.contains("@fragment"));
    }

    #[test]
    fn compiles_macro_redefinition_and_packed_vec4_audio_indexing() {
        let vert = r#"
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
    gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
    v_TexCoord = a_TexCoord;
}
"#;
        let frag = r#"
#include "common.h"
#define M_PI 3.14159265359
#define M_PI_2 1.57079632679
uniform sampler2D g_Texture0;
uniform float g_AudioSpectrum64Left[64];
varying vec2 v_TexCoord;
float sampleAudio(float barID) {
    return clamp(0.0, 1.0, g_AudioSpectrum64Left[barID / 4][barID % 4]);
}
void main() {
    vec4 tex = texSample2D(g_Texture0, v_TexCoord);
    float amp = sampleAudio(v_TexCoord.x * 63.0) * sin(M_PI_2);
    gl_FragColor = vec4(tex.rgb * amp, tex.a);
}
"#;
        let compiled = compile_we_shader_pair(vert, frag, &BTreeMap::new(), &|_| None, None)
            .expect("compile shader with redefined M_PI_2 and packed vec4 audio spectrum indexing");
        assert!(compiled.vert_wgsl.contains("@vertex"));
        assert!(compiled.frag_wgsl.contains("@fragment"));
        assert!(compiled.reflection.uses_audio);
    }
}
