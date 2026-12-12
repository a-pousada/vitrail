use crate::stdlib::{clean_room_include, clean_room_include_postlude};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

const MAX_INCLUDE_DEPTH: usize = 16;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UniformMeta {
    pub material_key: Option<String>,
    pub default_value: Option<Vec<f32>>,
    pub default_texture: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PreprocessedSource {
    pub code: String,
    pub uniform_meta: HashMap<String, UniformMeta>,
    pub effective_combos: BTreeMap<String, i32>,
}

/// Scans `// [COMBO] { ... }` comments and returns declared default combo values.
pub fn extract_combo_defaults(src: &str) -> BTreeMap<String, i32> {
    let mut combos = BTreeMap::new();
    for line in src.lines() {
        let Some(pos) = line.find("[COMBO]") else {
            continue;
        };
        let rest = line[pos + 7..].trim();
        let Some(brace) = rest.find('{') else {
            continue;
        };
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&rest[brace..])
            && let Some(name) = obj.get("combo").and_then(|v| v.as_str())
        {
            let default = obj
                .get("default")
                .and_then(|v| {
                    v.as_i64()
                        .map(|n| n as i32)
                        .or_else(|| v.as_bool().map(i32::from))
                })
                .unwrap_or(0);
            combos.entry(name.to_string()).or_insert(default);
        }
    }
    combos
}

/// Scans `uniform sampler2D g_TextureN; // { ..., "combo": "MASK" }` declarations
/// and returns `(slot, combo_name)` pairs. Wallpaper Engine automatically enables
/// `combo_name = 1` whenever `textures[slot]` is bound to a non-empty texture.
pub fn extract_texture_combos(src: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for line in src.lines() {
        let trimmed = line.trim();
        let Some(comment_pos) = trimmed.find("//") else {
            continue;
        };
        let decl = trimmed[..comment_pos].trim();
        if !decl.contains("sampler2D") || !decl.contains("g_Texture") {
            continue;
        }
        let Some(tpos) = decl.find("g_Texture") else {
            continue;
        };
        let after = &decl[tpos + "g_Texture".len()..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        let Ok(slot) = digits.parse::<usize>() else {
            continue;
        };
        let comment = trimmed[comment_pos + 2..].trim();
        let Some(brace) = comment.find('{') else {
            continue;
        };
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&comment[brace..])
            && let Some(combo) = obj.get("combo").and_then(|v| v.as_str())
            && !combo.trim().is_empty()
        {
            out.push((slot, combo.trim().to_string()));
        }
    }
    out
}

fn parse_default_floats(val: &Value) -> Option<Vec<f32>> {
    match val {
        Value::Number(n) => n.as_f64().map(|f| vec![f as f32]),
        Value::Bool(b) => Some(vec![if *b { 1.0 } else { 0.0 }]),
        Value::String(s) => {
            let nums: Vec<f32> = s
                .split_whitespace()
                .filter_map(|t| t.parse::<f32>().ok())
                .collect();
            if nums.is_empty() { None } else { Some(nums) }
        }
        Value::Array(arr) => {
            let nums: Vec<f32> = arr
                .iter()
                .filter_map(|v| v.as_f64().map(|f| f as f32))
                .collect();
            if nums.is_empty() { None } else { Some(nums) }
        }
        _ => None,
    }
}

/// Expands `#include` directives recursively and evaluates `#if`/`#ifdef`/`#ifndef`/
/// `#elif`/`#else`/`#endif` conditionals so downstream declaration rewriting only sees
/// active `uniform`/`attribute`/`varying` symbols for the chosen `[COMBO]` permutation.
pub fn preprocess_shader<F>(
    raw_src: &str,
    combo_overrides: &BTreeMap<String, i32>,
    include_loader: &F,
) -> PreprocessedSource
where
    F: Fn(&str) -> Option<String>,
{
    let mut expanded = String::with_capacity(raw_src.len() * 2);
    expand_includes(raw_src, include_loader, 0, &mut expanded);

    let mut effective_combos = extract_combo_defaults(&expanded);
    for (k, v) in combo_overrides {
        effective_combos.insert(k.clone(), *v);
    }

    let mut defines: HashMap<String, String> = HashMap::new();
    defines.insert("GLSL".to_string(), "1".to_string());
    defines.insert("HLSL".to_string(), "0".to_string());
    defines.insert("GLSL_VULKAN".to_string(), "1".to_string());
    for (k, v) in &effective_combos {
        defines.insert(k.clone(), v.to_string());
    }

    let mut uniform_meta = HashMap::new();
    let mut emitted_defines: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut out_lines = Vec::new();
    // Stack of (parent_active, branch_taken, current_active)
    let mut cond_stack: Vec<(bool, bool, bool)> = Vec::new();

    for raw_line in expanded.lines() {
        let trimmed = raw_line.trim();
        let parent_active = cond_stack.last().map(|s| s.2).unwrap_or(true);

        if let Some(rest) = trimmed.strip_prefix("#if ") {
            let cond = parent_active && eval_cond_expr(rest, &defines);
            cond_stack.push((parent_active, cond, cond));
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("#if(") {
            let expr = format!("({rest}");
            let cond = parent_active && eval_cond_expr(&expr, &defines);
            cond_stack.push((parent_active, cond, cond));
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("#ifdef ") {
            let sym = rest.split_whitespace().next().unwrap_or("");
            let cond = parent_active && defines.contains_key(sym);
            cond_stack.push((parent_active, cond, cond));
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("#ifndef ") {
            let sym = rest.split_whitespace().next().unwrap_or("");
            let cond = parent_active && !defines.contains_key(sym);
            cond_stack.push((parent_active, cond, cond));
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("#elif ") {
            if let Some(top) = cond_stack.last_mut() {
                if top.0 && !top.1 && eval_cond_expr(rest, &defines) {
                    top.1 = true;
                    top.2 = true;
                } else {
                    top.2 = false;
                }
            }
            continue;
        }
        if trimmed == "#else" || trimmed.starts_with("#else ") || trimmed.starts_with("#else/") {
            if let Some(top) = cond_stack.last_mut() {
                if top.0 && !top.1 {
                    top.1 = true;
                    top.2 = true;
                } else {
                    top.2 = false;
                }
            }
            continue;
        }
        if trimmed == "#endif" || trimmed.starts_with("#endif ") || trimmed.starts_with("#endif/") {
            cond_stack.pop();
            continue;
        }

        if !parent_active {
            continue;
        }

        if trimmed.starts_with("#require")
            || trimmed.starts_with("#version")
            || trimmed.starts_with("#extension")
            || trimmed.starts_with("precision ")
        {
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("#undef ") {
            if let Some(sym) = rest.split_whitespace().next() {
                defines.remove(sym);
                if emitted_defines.remove(sym) {
                    out_lines.push(format!("#undef {sym}"));
                }
            }
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("#define ") {
            let clean_rest = strip_line_comment(rest).trim();
            if let Some((lhs, rhs)) = split_define(clean_rest) {
                if !lhs.contains('(') {
                    defines.insert(lhs.to_string(), rhs.to_string());
                }
                // Preserve non-conflicting macro definitions for GLSL compiler.
                if !matches!(
                    lhs,
                    "GLSL"
                        | "HLSL"
                        | "highp"
                        | "mediump"
                        | "lowp"
                        | "texSample2D"
                        | "texSample2DLod"
                        | "texSample2DCompare"
                ) && !lhs.starts_with("CAST")
                {
                    let macro_name = lhs.split('(').next().unwrap_or(lhs).trim();
                    if !macro_name.is_empty() && !emitted_defines.insert(macro_name.to_string()) {
                        // GLSL/HLSL compilers tolerate redefining a macro (e.g. `#define M_PI_2`),
                        // whereas `pp-rs` treats redefinition as a hard `DefineRedefined` error.
                        out_lines.push(format!("#undef {macro_name}"));
                    }
                    out_lines.push(raw_line.to_string());
                }
            }
            continue;
        }

        // Capture JSON uniform metadata annotations: `uniform float g_Speed; // {"material":"speed","default":1}`
        if trimmed.starts_with("uniform ")
            && let Some(comment_idx) = trimmed.find("//")
        {
            let decl_part = trimmed[..comment_idx].trim();
            let comment_part = trimmed[comment_idx + 2..].trim();
            if let Some(brace) = comment_part.find('{')
                && let Ok(Value::Object(obj)) =
                    serde_json::from_str::<Value>(&comment_part[brace..])
                && let Some(var_name) = extract_decl_var_name(decl_part)
            {
                let material_key = obj
                    .get("material")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let default_value = obj.get("default").and_then(parse_default_floats);
                let default_texture = if decl_part.contains("sampler2D") {
                    obj.get("default")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                } else {
                    None
                };
                uniform_meta.insert(
                    var_name,
                    UniformMeta {
                        material_key,
                        default_value,
                        default_texture,
                    },
                );
            }
        }

        out_lines.push(raw_line.to_string());
    }

    PreprocessedSource {
        code: out_lines.join("\n"),
        uniform_meta,
        effective_combos,
    }
}

fn expand_includes<F>(src: &str, include_loader: &F, depth: usize, out: &mut String)
where
    F: Fn(&str) -> Option<String>,
{
    if depth > MAX_INCLUDE_DEPTH {
        return;
    }
    for line in src.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("#include") {
            let path = rest
                .trim()
                .trim_matches('"')
                .trim_matches('<')
                .trim_matches('>');
            if !path.is_empty() {
                if let Some(content) =
                    include_loader(path).or_else(|| clean_room_include(path).map(str::to_string))
                {
                    out.push_str("\n// begin include ");
                    out.push_str(path);
                    out.push('\n');
                    expand_includes(&content, include_loader, depth + 1, out);
                    if let Some(postlude) = clean_room_include_postlude(path) {
                        out.push_str(postlude);
                    }
                    out.push_str("\n// end include ");
                    out.push_str(path);
                    out.push('\n');
                }
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
}

fn strip_line_comment(s: &str) -> &str {
    s.split("//").next().unwrap_or(s)
}

fn split_define(s: &str) -> Option<(&str, &str)> {
    let mut chars = s.char_indices();
    while let Some((idx, ch)) = chars.next() {
        if ch.is_whitespace() {
            return Some((&s[..idx], s[idx..].trim()));
        }
        if ch == '(' {
            // Function-like macro: scan until matching ')'.
            for (end_idx, c2) in chars.by_ref() {
                if c2 == ')' {
                    return Some((&s[..=end_idx], s[end_idx + 1..].trim()));
                }
            }
        }
    }
    if s.is_empty() { None } else { Some((s, "1")) }
}

fn extract_decl_var_name(decl: &str) -> Option<String> {
    let before_semi = decl.split(';').next()?.trim();
    let before_eq = before_semi.split('=').next()?.trim();
    let last_tok = before_eq.split_whitespace().last()?;
    let name = last_tok.split('[').next()?.trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

// --- Lightweight C/GLSL integer preprocessor expression evaluator ---

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Num(i64),
    Ident(String),
    LParen,
    RParen,
    Not,
    BitNot,
    OrOr,
    AndAnd,
    BitOr,
    BitXor,
    BitAnd,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Plus,
    Minus,
    Mul,
    Div,
    Mod,
}

fn tokenize_cond(expr: &str) -> Vec<Tok> {
    let clean = strip_line_comment(expr);
    let bytes = clean.as_bytes();
    let mut toks = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        let two = bytes.get(i..i + 2);
        if let Some(pair) = two {
            let matched = match pair {
                b"||" => Some(Tok::OrOr),
                b"&&" => Some(Tok::AndAnd),
                b"==" => Some(Tok::Eq),
                b"!=" => Some(Tok::Ne),
                b"<=" => Some(Tok::Le),
                b">=" => Some(Tok::Ge),
                _ => None,
            };
            if let Some(t) = matched {
                toks.push(t);
                i += 2;
                continue;
            }
        }
        match b {
            b'(' => {
                toks.push(Tok::LParen);
                i += 1;
            }
            b')' => {
                toks.push(Tok::RParen);
                i += 1;
            }
            b'!' => {
                toks.push(Tok::Not);
                i += 1;
            }
            b'~' => {
                toks.push(Tok::BitNot);
                i += 1;
            }
            b'|' => {
                toks.push(Tok::BitOr);
                i += 1;
            }
            b'^' => {
                toks.push(Tok::BitXor);
                i += 1;
            }
            b'&' => {
                toks.push(Tok::BitAnd);
                i += 1;
            }
            b'<' => {
                toks.push(Tok::Lt);
                i += 1;
            }
            b'>' => {
                toks.push(Tok::Gt);
                i += 1;
            }
            b'+' => {
                toks.push(Tok::Plus);
                i += 1;
            }
            b'-' => {
                toks.push(Tok::Minus);
                i += 1;
            }
            b'*' => {
                toks.push(Tok::Mul);
                i += 1;
            }
            b'/' => {
                toks.push(Tok::Div);
                i += 1;
            }
            b'%' => {
                toks.push(Tok::Mod);
                i += 1;
            }
            b'0'..=b'9' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let s = &clean[start..i];
                let num = if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                    i64::from_str_radix(hex.trim_end_matches(['u', 'U', 'l', 'L']), 16).unwrap_or(0)
                } else {
                    s.trim_end_matches(['u', 'U', 'l', 'L'])
                        .parse::<i64>()
                        .unwrap_or(0)
                };
                toks.push(Tok::Num(num));
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                toks.push(Tok::Ident(clean[start..i].to_string()));
            }
            _ => {
                i += 1;
            }
        }
    }
    toks
}

struct ExprEval<'a> {
    toks: Vec<Tok>,
    pos: usize,
    defines: &'a HashMap<String, String>,
}

impl<'a> ExprEval<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn parse_or(&mut self) -> i64 {
        let mut lhs = self.parse_and();
        while self.peek() == Some(&Tok::OrOr) {
            self.next();
            let rhs = self.parse_and();
            lhs = i64::from(lhs != 0 || rhs != 0);
        }
        lhs
    }

    fn parse_and(&mut self) -> i64 {
        let mut lhs = self.parse_bitor();
        while self.peek() == Some(&Tok::AndAnd) {
            self.next();
            let rhs = self.parse_bitor();
            lhs = i64::from(lhs != 0 && rhs != 0);
        }
        lhs
    }

    fn parse_bitor(&mut self) -> i64 {
        let mut lhs = self.parse_bitxor();
        while self.peek() == Some(&Tok::BitOr) {
            self.next();
            lhs |= self.parse_bitxor();
        }
        lhs
    }

    fn parse_bitxor(&mut self) -> i64 {
        let mut lhs = self.parse_bitand();
        while self.peek() == Some(&Tok::BitXor) {
            self.next();
            lhs ^= self.parse_bitand();
        }
        lhs
    }

    fn parse_bitand(&mut self) -> i64 {
        let mut lhs = self.parse_eq();
        while self.peek() == Some(&Tok::BitAnd) {
            self.next();
            lhs &= self.parse_eq();
        }
        lhs
    }

    fn parse_eq(&mut self) -> i64 {
        let mut lhs = self.parse_rel();
        loop {
            match self.peek() {
                Some(Tok::Eq) => {
                    self.next();
                    lhs = i64::from(lhs == self.parse_rel());
                }
                Some(Tok::Ne) => {
                    self.next();
                    lhs = i64::from(lhs != self.parse_rel());
                }
                _ => break,
            }
        }
        lhs
    }

    fn parse_rel(&mut self) -> i64 {
        let mut lhs = self.parse_add();
        loop {
            match self.peek() {
                Some(Tok::Lt) => {
                    self.next();
                    lhs = i64::from(lhs < self.parse_add());
                }
                Some(Tok::Le) => {
                    self.next();
                    lhs = i64::from(lhs <= self.parse_add());
                }
                Some(Tok::Gt) => {
                    self.next();
                    lhs = i64::from(lhs > self.parse_add());
                }
                Some(Tok::Ge) => {
                    self.next();
                    lhs = i64::from(lhs >= self.parse_add());
                }
                _ => break,
            }
        }
        lhs
    }

    fn parse_add(&mut self) -> i64 {
        let mut lhs = self.parse_mul();
        loop {
            match self.peek() {
                Some(Tok::Plus) => {
                    self.next();
                    lhs = lhs.wrapping_add(self.parse_mul());
                }
                Some(Tok::Minus) => {
                    self.next();
                    lhs = lhs.wrapping_sub(self.parse_mul());
                }
                _ => break,
            }
        }
        lhs
    }

    fn parse_mul(&mut self) -> i64 {
        let mut lhs = self.parse_unary();
        loop {
            match self.peek() {
                Some(Tok::Mul) => {
                    self.next();
                    lhs = lhs.wrapping_mul(self.parse_unary());
                }
                Some(Tok::Div) => {
                    self.next();
                    let rhs = self.parse_unary();
                    lhs = if rhs != 0 { lhs / rhs } else { 0 };
                }
                Some(Tok::Mod) => {
                    self.next();
                    let rhs = self.parse_unary();
                    lhs = if rhs != 0 { lhs % rhs } else { 0 };
                }
                _ => break,
            }
        }
        lhs
    }

    fn parse_unary(&mut self) -> i64 {
        match self.peek() {
            Some(Tok::Not) => {
                self.next();
                i64::from(self.parse_unary() == 0)
            }
            Some(Tok::BitNot) => {
                self.next();
                !self.parse_unary()
            }
            Some(Tok::Minus) => {
                self.next();
                -self.parse_unary()
            }
            Some(Tok::Plus) => {
                self.next();
                self.parse_unary()
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> i64 {
        match self.next() {
            Some(Tok::Num(n)) => n,
            Some(Tok::LParen) => {
                let v = self.parse_or();
                if self.peek() == Some(&Tok::RParen) {
                    self.next();
                }
                v
            }
            Some(Tok::Ident(ident)) => {
                if ident == "defined" {
                    let has_paren = self.peek() == Some(&Tok::LParen);
                    if has_paren {
                        self.next();
                    }
                    let sym = match self.next() {
                        Some(Tok::Ident(name)) => name,
                        _ => String::new(),
                    };
                    if has_paren && self.peek() == Some(&Tok::RParen) {
                        self.next();
                    }
                    i64::from(self.defines.contains_key(&sym))
                } else if let Some(val) = self.defines.get(&ident) {
                    val.trim().parse::<i64>().unwrap_or(1)
                } else {
                    0
                }
            }
            _ => 0,
        }
    }
}

pub fn eval_cond_expr(expr: &str, defines: &HashMap<String, String>) -> bool {
    let toks = tokenize_cond(expr);
    if toks.is_empty() {
        return false;
    }
    let mut ev = ExprEval {
        toks,
        pos: 0,
        defines,
    };
    ev.parse_or() != 0
}
