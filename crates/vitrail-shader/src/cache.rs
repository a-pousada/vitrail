use crate::CompiledShaderProgram;
use directories::ProjectDirs;
use std::fs;
use std::path::{Path, PathBuf};

pub const COMPILER_CACHE_VERSION: &str = "vitrail-shader-v10";

pub fn default_shader_cache_dir() -> PathBuf {
    if let Some(dirs) = ProjectDirs::from("org", "vitrail", "vitrail") {
        return dirs.cache_dir().join("shader_cache");
    }
    PathBuf::from("/tmp/vitrail-shader-cache")
}

pub fn compute_cache_key(
    vert_src: &str,
    frag_src: &str,
    combos: &std::collections::BTreeMap<String, i32>,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(COMPILER_CACHE_VERSION.as_bytes());
    hasher.update(b"\0V\0");
    hasher.update(vert_src.as_bytes());
    hasher.update(b"\0F\0");
    hasher.update(frag_src.as_bytes());
    hasher.update(b"\0C\0");
    for (k, v) in combos {
        hasher.update(k.as_bytes());
        hasher.update(b"=");
        hasher.update(&v.to_le_bytes());
        hasher.update(b";");
    }
    hasher.finalize().to_hex().to_string()
}

pub fn load_cached(cache_dir: &Path, key: &str) -> Option<CompiledShaderProgram> {
    let path = cache_dir.join(format!("{key}.json"));
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn store_cached(cache_dir: &Path, key: &str, program: &CompiledShaderProgram) {
    if fs::create_dir_all(cache_dir).is_err() {
        return;
    }
    let path = cache_dir.join(format!("{key}.json"));
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    if let Ok(json) = serde_json::to_vec(program)
        && fs::write(&tmp, json).is_ok()
    {
        let _ = fs::rename(&tmp, &path);
    }
}
