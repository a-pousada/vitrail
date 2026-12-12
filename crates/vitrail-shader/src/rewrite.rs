use crate::preprocess::{PreprocessedSource, UniformMeta};
use crate::stdlib::GLSL_PREAMBLE;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UniformGlslType {
    Float,
    Int,
    Bool,
    Vec2,
    Vec3,
    Vec4,
    Mat2,
    Mat3,
    Mat4,
}

impl UniformGlslType {
    pub fn from_glsl(raw: &str) -> Option<Self> {
        match raw {
            "float" | "half" => Some(Self::Float),
            "int" | "uint" => Some(Self::Int),
            "bool" => Some(Self::Bool),
            "vec2" | "float2" | "half2" => Some(Self::Vec2),
            "vec3" | "float3" | "half3" => Some(Self::Vec3),
            "vec4" | "float4" | "half4" => Some(Self::Vec4),
            "mat2" | "float2x2" => Some(Self::Mat2),
            "mat3" | "float3x3" => Some(Self::Mat3),
            "mat4" | "float4x4" => Some(Self::Mat4),
            _ => None,
        }
    }

    pub fn glsl_name(self) -> &'static str {
        match self {
            Self::Float => "float",
            Self::Int => "int",
            Self::Bool => "uint",
            Self::Vec2 => "vec2",
            Self::Vec3 => "vec3",
            Self::Vec4 => "vec4",
            Self::Mat2 => "mat2",
            Self::Mat3 => "mat3",
            Self::Mat4 => "mat4",
        }
    }

    /// Returns `(std140_alignment, std140_size)` in bytes.
    pub fn std140_layout(self) -> (usize, usize) {
        match self {
            Self::Float | Self::Int | Self::Bool => (4, 4),
            Self::Vec2 => (8, 8),
            Self::Vec3 => (16, 12),
            Self::Vec4 => (16, 16),
            Self::Mat2 => (16, 32),
            Self::Mat3 => (16, 48),
            Self::Mat4 => (16, 64),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UniformField {
    pub name: String,
    pub ty: UniformGlslType,
    pub array_len: Option<usize>,
    pub offset: usize,
    pub size: usize,
    pub material_key: Option<String>,
    pub default_value: Option<Vec<f32>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextureBinding {
    pub name: String,
    pub slot: u32,
    pub tex_binding: u32,
    pub sampler_binding: u32,
    #[serde(default)]
    pub default_texture: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShaderReflection {
    pub uniform_block_size: usize,
    pub uniforms: Vec<UniformField>,
    pub textures: Vec<TextureBinding>,
    pub uses_pointer: bool,
    pub uses_audio: bool,
    pub effective_combos: BTreeMap<String, i32>,
}

#[derive(Debug, Clone)]
pub struct RewrittenPair {
    pub vert_glsl450: String,
    pub frag_glsl450: String,
    pub reflection: ShaderReflection,
}

#[derive(Debug, Clone)]
struct DeclVar {
    ty: String,
    name: String,
    array_len: Option<usize>,
}

fn canonical_attr_location(name: &str) -> Option<u32> {
    match name {
        "a_Position" => Some(0),
        "a_TexCoord" | "a_TexCoordVec4" => Some(1),
        "a_Normal" => Some(2),
        "a_Color" => Some(3),
        "a_BlendIndices" => Some(4),
        "a_BlendWeights" => Some(5),
        "a_Tangent4" | "a_Tangent" => Some(6),
        _ => None,
    }
}

fn parse_sampler_slot(name: &str) -> Option<u32> {
    let suffix = name.strip_prefix("g_Texture")?;
    suffix.parse::<u32>().ok()
}

fn strip_comment_tail(line: &str) -> &str {
    line.split("//").next().unwrap_or(line)
}

fn parse_decl_line(trimmed: &str, keyword: &str) -> Option<DeclVar> {
    let rest = trimmed.strip_prefix(keyword)?.trim();
    let before_semi = strip_comment_tail(rest).split(';').next()?.trim();
    let before_eq = before_semi.split('=').next()?.trim();
    let mut tokens: Vec<&str> = before_eq
        .split_whitespace()
        .filter(|t| {
            !matches!(
                *t,
                "highp" | "mediump" | "lowp" | "flat" | "smooth" | "noperspective"
            )
        })
        .collect();
    if tokens.len() < 2 {
        return None;
    }
    let raw_name = tokens.pop()?;
    let ty = tokens.pop()?.to_string();
    let (name, array_len) = if let Some((base, bracket)) = raw_name.split_once('[') {
        let len_str = bracket.trim_end_matches(']').trim();
        let len = len_str.parse::<usize>().ok().unwrap_or(1);
        (base.to_string(), Some(len.max(1)))
    } else {
        (raw_name.to_string(), None)
    };
    if name.is_empty() {
        return None;
    }
    Some(DeclVar {
        ty,
        name,
        array_len,
    })
}

fn vec_width(ty: &str) -> u8 {
    match ty {
        "float" => 1,
        "vec2" => 2,
        "vec3" => 3,
        "vec4" => 4,
        _ => 0,
    }
}

fn convert_vec_expr(var: &str, src_ty: &str, dst_ty: &str) -> String {
    if src_ty == dst_ty {
        return var.to_string();
    }
    match (src_ty, dst_ty) {
        ("float", "vec2") => format!("vec2({var}, 0.0)"),
        ("float", "vec3") => format!("vec3({var}, 0.0, 0.0)"),
        ("float", "vec4") => format!("vec4({var}, 0.0, 0.0, 0.0)"),
        ("vec2", "vec3") => format!("vec3({var}, 0.0)"),
        ("vec2", "vec4") => format!("vec4({var}, 0.0, 0.0)"),
        ("vec3", "vec4") => format!("vec4({var}, 0.0)"),
        ("vec4", "vec3") => format!("{var}.xyz"),
        ("vec4", "vec2") | ("vec3", "vec2") => format!("{var}.xy"),
        ("vec4", "float") | ("vec3", "float") | ("vec2", "float") => format!("{var}.x"),
        _ => var.to_string(),
    }
}

fn align_up(offset: usize, align: usize) -> usize {
    if align <= 1 {
        return offset;
    }
    let rem = offset % align;
    if rem == 0 {
        offset
    } else {
        offset + (align - rem)
    }
}

fn rename_reserved_identifiers(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len() + 64);
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        // Preserve line comments verbatim.
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push_str(&src[start..i]);
            continue;
        }
        // Preserve block comments verbatim.
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push_str(&src[start..i]);
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &src[start..i];
            let prev_is_dot = start > 0 && bytes[start - 1] == b'.';
            if !prev_is_dot {
                match ident {
                    "sample" => out.push_str("_vitrail_kw_sample"),
                    "input" => out.push_str("_vitrail_kw_input"),
                    "output" => out.push_str("_vitrail_kw_output"),
                    "filter" => out.push_str("_vitrail_kw_filter"),
                    _ => out.push_str(ident),
                }
            } else {
                out.push_str(ident);
            }
            continue;
        }
        let ch = src[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn rewrite_body_tokens(src: &str, is_frag: bool) -> String {
    let mut s = rename_reserved_identifiers(src)
        .replace("texture2DLod(", "textureLod(")
        .replace("texture2DProj(", "textureProj(")
        .replace("texture2D(", "texture(")
        .replace("shadow2D(", "texture(");
    if is_frag {
        s = s.replace("gl_FragColor", "_vitrail_frag_color");
    }
    s
}

/// Rewrites preprocessed Wallpaper Engine vertex + fragment shaders into strict Vulkan GLSL 450
/// ready for `naga::front::glsl::Frontend`, unifying uniform buffers (`set=0, binding=0`) and
/// separate texture/sampler pairs (`set=0, binding=1+N*2, 2+N*2`) across both stages.
pub fn rewrite_pair_to_glsl450(
    vert: &PreprocessedSource,
    frag: &PreprocessedSource,
) -> RewrittenPair {
    let mut varyings: BTreeMap<String, DeclVar> = BTreeMap::new();
    let mut vert_varyings: BTreeSet<String> = BTreeSet::new();
    let mut vert_varying_lens: HashMap<String, Option<usize>> = HashMap::new();
    let mut uniforms: BTreeMap<String, (UniformGlslType, Option<usize>)> = BTreeMap::new();
    let mut samplers: BTreeMap<String, u32> = BTreeMap::new();
    let mut used_slots: BTreeSet<u32> = BTreeSet::new();
    let mut uniform_meta: HashMap<String, UniformMeta> = vert.uniform_meta.clone();
    for (k, v) in &frag.uniform_meta {
        uniform_meta.entry(k.clone()).or_insert_with(|| v.clone());
    }

    let mut scan_stage = |code: &str, is_vert: bool| {
        for line in code.lines() {
            let trimmed = line.trim();
            if let Some(v) = parse_decl_line(trimmed, "varying ") {
                if is_vert {
                    vert_varyings.insert(v.name.clone());
                    vert_varying_lens.insert(v.name.clone(), v.array_len);
                }
                varyings
                    .entry(v.name.clone())
                    .and_modify(|existing| {
                        if vec_width(&v.ty) > vec_width(&existing.ty) {
                            existing.ty = v.ty.clone();
                        }
                        existing.array_len = match (existing.array_len, v.array_len) {
                            (Some(a), Some(b)) => Some(a.max(b)),
                            (a, b) => a.or(b),
                        };
                    })
                    .or_insert(v);
            } else if let Some(u) = parse_decl_line(trimmed, "uniform ") {
                if u.ty == "sampler2D" || u.ty == "sampler2DShadow" {
                    if let Some(slot) = parse_sampler_slot(&u.name) {
                        samplers.insert(u.name, slot);
                        used_slots.insert(slot);
                    } else {
                        samplers.entry(u.name).or_insert_with(|| {
                            let mut next = 0u32;
                            while used_slots.contains(&next) {
                                next += 1;
                            }
                            used_slots.insert(next);
                            next
                        });
                    }
                } else if let Some(ty) = UniformGlslType::from_glsl(&u.ty) {
                    uniforms.entry(u.name).or_insert((ty, u.array_len));
                }
            }
        }
    };

    scan_stage(&vert.code, true);
    scan_stage(&frag.code, false);

    // Compute exact std140 offsets for the unified uniform block.
    let mut fields = Vec::with_capacity(uniforms.len());
    let mut offset = 0usize;
    for (name, (ty, array_len)) in &uniforms {
        let (base_align, base_size) = ty.std140_layout();
        let (align, size) = if let Some(count) = array_len {
            // In std140, array stride is rounded up to a multiple of 16 bytes.
            let stride = align_up(base_size, 16);
            (16, stride * (*count))
        } else {
            (base_align, base_size)
        };
        offset = align_up(offset, align);
        let meta = uniform_meta.get(name);
        fields.push(UniformField {
            name: name.clone(),
            ty: *ty,
            array_len: *array_len,
            offset,
            size,
            material_key: meta.and_then(|m| m.material_key.clone()),
            default_value: meta.and_then(|m| m.default_value.clone()),
        });
        offset += size;
    }
    let uniform_block_size = align_up(offset.max(16), 16);

    let mut textures: Vec<TextureBinding> = samplers
        .iter()
        .map(|(name, &slot)| TextureBinding {
            name: name.clone(),
            slot,
            tex_binding: 1 + slot * 2,
            sampler_binding: 2 + slot * 2,
            default_texture: uniform_meta
                .get(name)
                .and_then(|m| m.default_texture.clone()),
        })
        .collect();
    textures.sort_by_key(|t| t.slot);

    let mut varying_locations: HashMap<String, u32> = HashMap::new();
    let mut next_var_loc = 0u32;
    for (name, v) in &varyings {
        varying_locations.insert(name.clone(), next_var_loc);
        next_var_loc += v.array_len.unwrap_or(1) as u32;
    }

    let mut effective_combos = vert.effective_combos.clone();
    for (k, v) in &frag.effective_combos {
        effective_combos.insert(k.clone(), *v);
    }

    let build_stage = |raw_code: &str, is_frag: bool| -> String {
        let mut header = String::from("#version 450\n");
        header.push_str(GLSL_PREAMBLE);
        header.push('\n');
        for (k, v) in &effective_combos {
            header.push_str(&format!("#ifndef {k}\n#define {k} {v}\n#endif\n"));
        }

        let mut array_shadows: Vec<(String, UniformGlslType, usize)> = Vec::new();
        let mut bool_shadows: Vec<String> = Vec::new();
        if !fields.is_empty() {
            header.push_str("layout(std140, set = 0, binding = 0) uniform VitrailUniforms {\n");
            for f in &fields {
                if let Some(cnt) = f.array_len {
                    // WGSL uniform address space requires 16-byte array element stride;
                    // pack scalar/vec2/vec3 arrays into 16-byte vector slots matching std140.
                    let ubo_ty = match f.ty {
                        UniformGlslType::Float | UniformGlslType::Vec2 | UniformGlslType::Vec3 => {
                            "vec4"
                        }
                        UniformGlslType::Int => "ivec4",
                        UniformGlslType::Bool => "uvec4",
                        _ => f.ty.glsl_name(),
                    };
                    header.push_str(&format!(
                        "    {} _vitrail_ubo_{}[{}];\n",
                        ubo_ty, f.name, cnt
                    ));
                    array_shadows.push((f.name.clone(), f.ty, cnt));
                } else if f.ty == UniformGlslType::Bool {
                    header.push_str(&format!("    uint _vitrail_ubo_{};\n", f.name));
                    bool_shadows.push(f.name.clone());
                } else {
                    header.push_str(&format!("    {} {};\n", f.ty.glsl_name(), f.name));
                }
            }
            header.push_str("};\n");
            for (name, ty, cnt) in &array_shadows {
                header.push_str(&format!("{} {name}[{cnt}];\n", ty.glsl_name()));
            }
            for name in &bool_shadows {
                header.push_str(&format!("bool {name};\n"));
            }
        }

        for t in &textures {
            header.push_str(&format!(
                "layout(set = 0, binding = {}) uniform texture2D _vitrail_tex_{};\n",
                t.tex_binding, t.slot
            ));
            header.push_str(&format!(
                "layout(set = 0, binding = {}) uniform sampler _vitrail_samp_{};\n",
                t.sampler_binding, t.slot
            ));
            header.push_str(&format!(
                "#define {} sampler2D(_vitrail_tex_{}, _vitrail_samp_{})\n",
                t.name, t.slot, t.slot
            ));
        }

        if is_frag {
            header.push_str("layout(location = 0) out vec4 _vitrail_frag_color;\n");
        }

        let mut next_attr_loc = 8u32;
        let mut body_lines = Vec::new();
        let mut frag_varying_copies: Vec<(String, String, String)> = Vec::new();
        let mut vert_varying_exports: Vec<(String, String, String)> = Vec::new();
        let mut vert_array_inits: Vec<(String, String, usize)> = Vec::new();
        let mut frag_array_copies: Vec<(String, String, String, usize, usize)> = Vec::new();
        for line in raw_code.lines() {
            let trimmed = line.trim();
            if !is_frag && let Some(attr) = parse_decl_line(trimmed, "attribute ") {
                let loc = canonical_attr_location(&attr.name).unwrap_or_else(|| {
                    let l = next_attr_loc;
                    next_attr_loc += 1;
                    l
                });
                body_lines.push(format!(
                    "layout(location = {loc}) in {} {};",
                    attr.ty, attr.name
                ));
                continue;
            }
            if let Some(v) = parse_decl_line(trimmed, "varying ") {
                let loc = *varying_locations.get(&v.name).unwrap_or(&0);
                let wire_ty = varyings
                    .get(&v.name)
                    .map(|g| g.ty.as_str())
                    .unwrap_or(v.ty.as_str());
                if let Some(cnt) = v.array_len {
                    if is_frag {
                        if vert_varyings.contains(&v.name) {
                            let vert_cnt = vert_varying_lens
                                .get(&v.name)
                                .copied()
                                .flatten()
                                .unwrap_or(cnt)
                                .min(cnt);
                            body_lines.push(format!(
                                "layout(location = {loc}) in {wire_ty} _vitrail_in_{}[{vert_cnt}];",
                                v.name
                            ));
                            body_lines.push(format!("{} {}[{cnt}];", v.ty, v.name));
                            frag_array_copies.push((
                                v.name.clone(),
                                wire_ty.to_string(),
                                v.ty.clone(),
                                vert_cnt,
                                cnt,
                            ));
                        } else {
                            body_lines.push(format!("{} {}[{cnt}];", v.ty, v.name));
                            frag_array_copies.push((
                                v.name.clone(),
                                v.ty.clone(),
                                v.ty.clone(),
                                0,
                                cnt,
                            ));
                        }
                    } else {
                        body_lines.push(format!(
                            "layout(location = {loc}) out {wire_ty} {}[{cnt}];",
                            v.name
                        ));
                        vert_array_inits.push((v.name.clone(), wire_ty.to_string(), cnt));
                    }
                } else if is_frag {
                    if vert_varyings.contains(&v.name) {
                        // Shadow fragment varyings into mutable globals so legacy shaders that
                        // assign to `v_TexCoord` (or mismatch vec2/vec4 across stages) compile cleanly.
                        body_lines.push(format!(
                            "layout(location = {loc}) in {wire_ty} _vitrail_in_{};",
                            v.name
                        ));
                        body_lines.push(format!("{} {};", v.ty, v.name));
                        frag_varying_copies.push((
                            v.name.clone(),
                            wire_ty.to_string(),
                            v.ty.clone(),
                        ));
                    } else {
                        // Fragment declared a varying not exported by the vertex stage (e.g.
                        // unused `v_Scroll` in `waterripple`/`waterflow`); keep it zeroed locally
                        // so wgpu does not demand a nonexistent vertex output location.
                        body_lines.push(format!("{} {} = {}(0.0);", v.ty, v.name, v.ty));
                    }
                } else if v.ty != wire_ty {
                    body_lines.push(format!(
                        "layout(location = {loc}) out {wire_ty} _vitrail_out_{};",
                        v.name
                    ));
                    body_lines.push(format!("{} {};", v.ty, v.name));
                    vert_varying_exports.push((v.name.clone(), v.ty.clone(), wire_ty.to_string()));
                } else {
                    body_lines.push(format!("layout(location = {loc}) out {} {};", v.ty, v.name));
                }
                continue;
            }
            if parse_decl_line(trimmed, "uniform ").is_some() {
                // Already emitted in the unified std140 block or texture bindings above.
                continue;
            }
            body_lines.push(line.to_string());
        }

        let mut rewritten_body = rewrite_body_tokens(&body_lines.join("\n"), is_frag);
        let scalar_arrays: Vec<(String, usize)> = array_shadows
            .iter()
            .filter(|(_, ty, _)| {
                matches!(
                    ty,
                    UniformGlslType::Float | UniformGlslType::Int | UniformGlslType::Bool
                )
            })
            .map(|(name, _, cnt)| (name.clone(), *cnt))
            .collect();
        if !scalar_arrays.is_empty() {
            rewritten_body = rewrite_packed_scalar_array_indexing(&rewritten_body, &scalar_arrays);
        }
        let mut prologue = String::new();
        for (name, ty, cnt) in &array_shadows {
            let rhs = match ty {
                UniformGlslType::Float | UniformGlslType::Int => {
                    format!("_vitrail_ubo_{name}[_vi].x")
                }
                UniformGlslType::Bool => format!("(_vitrail_ubo_{name}[_vi].x != 0u)"),
                UniformGlslType::Vec2 => format!("_vitrail_ubo_{name}[_vi].xy"),
                UniformGlslType::Vec3 => format!("_vitrail_ubo_{name}[_vi].xyz"),
                _ => format!("_vitrail_ubo_{name}[_vi]"),
            };
            prologue.push_str(&format!(
                "    for (int _vi = 0; _vi < {cnt}; ++_vi) {{ {name}[_vi] = {rhs}; }}\n"
            ));
        }
        for name in &bool_shadows {
            prologue.push_str(&format!("    {name} = (_vitrail_ubo_{name} != 0u);\n"));
        }
        for (name, src_ty, dst_ty) in &frag_varying_copies {
            let expr = convert_vec_expr(&format!("_vitrail_in_{name}"), src_ty, dst_ty);
            prologue.push_str(&format!("    {name} = {expr};\n"));
        }
        for (name, ty, cnt) in &vert_array_inits {
            prologue.push_str(&format!(
                "    for (int _vi = 0; _vi < {cnt}; ++_vi) {{ {name}[_vi] = {ty}(0.0); }}\n"
            ));
        }
        for (name, src_ty, dst_ty, vert_cnt, frag_cnt) in &frag_array_copies {
            if *vert_cnt > 0 {
                let expr = convert_vec_expr(&format!("_vitrail_in_{name}[_vi]"), src_ty, dst_ty);
                prologue.push_str(&format!(
                    "    for (int _vi = 0; _vi < {vert_cnt}; ++_vi) {{ {name}[_vi] = {expr}; }}\n"
                ));
            }
            if *frag_cnt > *vert_cnt {
                prologue.push_str(&format!(
                    "    for (int _vi = {vert_cnt}; _vi < {frag_cnt}; ++_vi) {{ {name}[_vi] = {dst_ty}(0.0); }}\n"
                ));
            }
        }
        if !prologue.is_empty()
            && let Some(main_pos) = rewritten_body.find("void main")
            && let Some(brace_rel) = rewritten_body[main_pos..].find('{')
        {
            let insert_at = main_pos + brace_rel + 1;
            rewritten_body.insert_str(insert_at, &format!("\n{prologue}"));
        }
        if !vert_varying_exports.is_empty()
            && let Some(main_pos) = rewritten_body.find("void main")
        {
            rewritten_body.replace_range(
                main_pos..main_pos + "void main".len(),
                "void _vitrail_user_main",
            );
            rewritten_body.push_str("\nvoid main() {\n    _vitrail_user_main();\n");
            for (name, src_ty, dst_ty) in &vert_varying_exports {
                let expr = convert_vec_expr(name, src_ty, dst_ty);
                rewritten_body.push_str(&format!("    _vitrail_out_{name} = {expr};\n"));
            }
            rewritten_body.push_str("}\n");
        }
        if rewritten_body.contains("rotateVec2(") && !rewritten_body.contains("vec2 rotateVec2(") {
            header.push_str(
                "vec2 rotateVec2(vec2 v, float a) { float s = sin(a); float c = cos(a); return vec2(v.x * c - v.y * s, v.x * s + v.y * c); }\n",
            );
        }
        header.push_str(&rewritten_body);
        header
    };

    let vert_glsl450 = build_stage(&vert.code, false);
    let frag_glsl450 = build_stage(&frag.code, true);

    let uses_pointer = fields
        .iter()
        .any(|f| f.name == "g_PointerPosition" || f.name == "g_PointerPositionLast");
    let uses_audio = fields.iter().any(|f| f.name.starts_with("g_AudioSpectrum"));

    RewrittenPair {
        vert_glsl450,
        frag_glsl450,
        reflection: ShaderReflection {
            uniform_block_size,
            uniforms: fields,
            textures,
            uses_pointer,
            uses_audio,
            effective_combos,
        },
    }
}

fn rewrite_packed_scalar_array_indexing(src: &str, scalar_arrays: &[(String, usize)]) -> String {
    let mut out = src.to_string();
    for (name, cnt) in scalar_arrays {
        if *cnt == 0 || !out.contains(name.as_str()) {
            continue;
        }
        let mut rebuilt = String::with_capacity(out.len());
        let bytes = out.as_bytes();
        let name_bytes = name.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            let matches_ident = bytes[i..].starts_with(name_bytes)
                && (i == 0 || !is_ident_char(bytes[i - 1]))
                && (i + name_bytes.len() < bytes.len()
                    && !is_ident_char(bytes[i + name_bytes.len()]));
            if matches_ident
                && let Some((end_pos, idx_expr)) =
                    parse_packed_vec4_double_index(&out, i + name_bytes.len())
            {
                rebuilt.push_str(name);
                rebuilt.push_str(&format!(
                    "[clamp(int({idx_expr}), 0, {})]",
                    cnt.saturating_sub(1)
                ));
                i = end_pos;
                continue;
            }
            let ch = out[i..].chars().next().unwrap();
            rebuilt.push(ch);
            i += ch.len_utf8();
        }
        out = rebuilt;
    }
    out
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn find_matching_bracket(s: &str, open_pos: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.get(open_pos) != Some(&b'[') {
        return None;
    }
    let mut depth = 0i32;
    for (offset, &b) in bytes[open_pos..].iter().enumerate() {
        match b {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open_pos + offset);
                }
            }
            _ => {}
        }
    }
    None
}

/// Parses `[<expr> / 4][<expr> % 4]` (with optional whitespace or `.0`) right after a scalar
/// uniform array identifier (e.g. `g_AudioSpectrum64Left[barID / 4][barID % 4]`), returning the
/// end byte index and the inner `<expr>`.
fn parse_packed_vec4_double_index(s: &str, start: usize) -> Option<(usize, String)> {
    let bytes = s.as_bytes();
    let mut p = start;
    while p < bytes.len() && bytes[p].is_ascii_whitespace() {
        p += 1;
    }
    let first_close = find_matching_bracket(s, p)?;
    let first_inner = s[p + 1..first_close].trim();

    let mut p2 = first_close + 1;
    while p2 < bytes.len() && bytes[p2].is_ascii_whitespace() {
        p2 += 1;
    }
    let second_close = find_matching_bracket(s, p2)?;
    let second_inner = s[p2 + 1..second_close].trim();

    let strip_div_or_mod_4 = |expr: &str, op: char| -> Option<String> {
        let mut depth = 0i32;
        let mut split_idx = None;
        for (idx, ch) in expr.char_indices() {
            match ch {
                '(' | '[' => depth += 1,
                ')' | ']' => depth -= 1,
                c if c == op && depth == 0 => split_idx = Some(idx),
                _ => {}
            }
        }
        let idx = split_idx?;
        let lhs = expr[..idx].trim();
        let rhs = expr[idx + 1..].trim();
        if matches!(rhs, "4" | "4.0" | "4." | "4u") && !lhs.is_empty() {
            Some(lhs.to_string())
        } else {
            None
        }
    };

    let lhs_div = strip_div_or_mod_4(first_inner, '/')?;
    let lhs_mod = strip_div_or_mod_4(second_inner, '%')?;
    if lhs_div.replace(' ', "") != lhs_mod.replace(' ', "") {
        return None;
    }
    Some((second_close + 1, lhs_div))
}
