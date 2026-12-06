use anyhow::Result;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use vitrail_format::scene::{
    EffectDocument, MaterialDocument, ModelDocument, SceneDocument, parse_json_lenient,
};
use vitrail_format::tex::{TexImage, TexPayload};
use vitrail_format::vfs::SceneVfs;
use vitrail_shader::{ShaderCompileError, compile_we_shader_pair};
use vitrail_steam::{
    WorkshopWallpaperType, discover_local_workshop, discover_wallpaper_engine_assets_dir,
};

#[derive(Debug, Clone, Serialize)]
pub struct FailureBucket {
    pub category: String,
    pub count: usize,
    pub samples: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CompatScanReport {
    pub base_assets_found: bool,
    pub scenes_scanned: usize,
    pub pkgs_total: usize,
    pub pkgs_ok: usize,
    pub scenes_json_total: usize,
    pub scenes_json_ok: usize,
    pub tex_total: usize,
    pub tex_ok: usize,
    pub tex_mp4: usize,
    pub tex_embedded_image: usize,
    pub shader_passes_total: usize,
    pub shader_passes_ok: usize,
    pub unique_shaders_total: usize,
    pub unique_shaders_ok: usize,
    pub pkg_pass_rate_pct: f64,
    pub tex_pass_rate_pct: f64,
    pub shader_pass_rate_pct: f64,
    pub unique_shader_pass_rate_pct: f64,
    pub top_failures: Vec<FailureBucket>,
}

fn pct(ok: usize, total: usize) -> f64 {
    if total == 0 {
        100.0
    } else {
        (ok as f64 / total as f64) * 100.0
    }
}

fn record_failure(
    buckets: &mut HashMap<String, (usize, Vec<String>)>,
    category: String,
    sample: String,
) {
    let entry = buckets.entry(category).or_insert_with(|| (0, Vec::new()));
    entry.0 += 1;
    if entry.1.len() < 4 && !entry.1.contains(&sample) {
        entry.1.push(sample);
    }
}

fn categorize_shader_error(err: &ShaderCompileError) -> String {
    let raw = err.to_string();
    // Collapse verbose spans/line numbers to group root causes cleanly.
    let short: String = raw
        .lines()
        .next()
        .unwrap_or(&raw)
        .chars()
        .take(120)
        .collect();
    // Strip exact byte spans like `span: 123..130` for better Pareto aggregation.
    if let Some(idx) = short.find("meta: Span") {
        let head = short[..idx].trim();
        let tail = short[idx..]
            .find("kind:")
            .map(|k| &short[idx + k..])
            .unwrap_or("");
        return format!("{head} {tail}");
    }
    short
}

pub fn run_compat_scan(dir: Option<PathBuf>) -> Result<CompatScanReport> {
    let base_assets = discover_wallpaper_engine_assets_dir(&[]);
    let base_assets_found = base_assets.is_some();

    let scene_dirs: Vec<(String, PathBuf)> = if let Some(d) = dir {
        if d.join("scene.pkg").is_file() || d.join("scene.json").is_file() {
            vec![(
                d.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("scene")
                    .to_string(),
                d,
            )]
        } else {
            let mut out = Vec::new();
            if let Ok(rd) = std::fs::read_dir(&d) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_dir()
                        && (p.join("scene.pkg").is_file() || p.join("scene.json").is_file())
                    {
                        out.push((ent.file_name().to_string_lossy().into_owned(), p));
                    }
                }
            }
            out.sort_by(|a, b| a.0.cmp(&b.0));
            out
        }
    } else {
        discover_local_workshop(&[])
            .into_iter()
            .filter(|item| item.wallpaper_type == WorkshopWallpaperType::Scene)
            .map(|item| (item.workshop_id.unwrap_or(item.id), item.root_dir))
            .collect()
    };

    let mut pkgs_total = 0usize;
    let mut pkgs_ok = 0usize;
    let mut scenes_json_total = 0usize;
    let mut scenes_json_ok = 0usize;
    let mut tex_total = 0usize;
    let mut tex_ok = 0usize;
    let mut tex_mp4 = 0usize;
    let mut tex_embedded_image = 0usize;
    let mut shader_passes_total = 0usize;
    let mut shader_passes_ok = 0usize;

    // Cache unique (shader_name, combos, vert_hash, frag_hash) results across corpus.
    let mut unique_shader_results: HashMap<String, Result<(), String>> = HashMap::new();
    let mut failure_buckets: HashMap<String, (usize, Vec<String>)> = HashMap::new();

    for (id, root_dir) in &scene_dirs {
        let has_pkg = root_dir.join("scene.pkg").is_file();
        if has_pkg {
            pkgs_total += 1;
        }

        let vfs = match SceneVfs::open(root_dir, base_assets.clone()) {
            Ok(v) => {
                if has_pkg {
                    pkgs_ok += 1;
                }
                v
            }
            Err(err) => {
                record_failure(
                    &mut failure_buckets,
                    format!("pkg-open: {}", err.root_cause()),
                    id.clone(),
                );
                continue;
            }
        };

        // Scan every .tex entry inside scene.pkg.
        if let Some(pkg) = &vfs.pkg {
            for ent in pkg.entries() {
                if ent.path.to_ascii_lowercase().ends_with(".tex") {
                    tex_total += 1;
                    if let Some(bytes) = pkg.get(&ent.path) {
                        match TexImage::from_bytes(bytes) {
                            Ok(img) => {
                                tex_ok += 1;
                                match img.payload {
                                    TexPayload::EmbeddedMp4(_) => tex_mp4 += 1,
                                    TexPayload::EmbeddedImage(_) => tex_embedded_image += 1,
                                    TexPayload::GpuMipmaps { .. } => {}
                                }
                            }
                            Err(err) => {
                                record_failure(
                                    &mut failure_buckets,
                                    format!("tex-parse: {err}"),
                                    format!("{id}:{}", ent.path),
                                );
                            }
                        }
                    }
                }
            }
        }

        // Parse scene.json (or project.json `file`, e.g. gifscene.json).
        scenes_json_total += 1;
        let Some(scene_str) = vfs.read_scene_json() else {
            record_failure(
                &mut failure_buckets,
                "scene-json: missing scene.json".to_string(),
                id.clone(),
            );
            continue;
        };
        let scene: SceneDocument = match parse_json_lenient(&scene_str) {
            Ok(doc) => {
                scenes_json_ok += 1;
                doc
            }
            Err(err) => {
                record_failure(
                    &mut failure_buckets,
                    format!("scene-json: {err}"),
                    id.clone(),
                );
                continue;
            }
        };

        let include_loader = |inc: &str| -> Option<String> {
            let clean = inc.trim().replace('\\', "/");
            vfs.read_string(&format!("shaders/{clean}"))
                .or_else(|| vfs.read_string(&clean))
        };

        let mut test_shader = |shader_name: &str, combos: &BTreeMap<String, i32>| {
            shader_passes_total += 1;
            let Some((vert_src, frag_src)) = vfs.read_shader_sources(shader_name) else {
                record_failure(
                    &mut failure_buckets,
                    format!("shader-missing: {shader_name}"),
                    format!("{id}:{shader_name}"),
                );
                return;
            };

            let mut key_hasher = blake3::Hasher::new();
            key_hasher.update(shader_name.as_bytes());
            key_hasher.update(vert_src.as_bytes());
            key_hasher.update(frag_src.as_bytes());
            for (k, v) in combos {
                key_hasher.update(k.as_bytes());
                key_hasher.update(&v.to_le_bytes());
            }
            let unique_key = format!("{shader_name}#{}", key_hasher.finalize().to_hex());

            let outcome = unique_shader_results
                .entry(unique_key)
                .or_insert_with(|| {
                    compile_we_shader_pair(&vert_src, &frag_src, combos, &include_loader, None)
                        .map(|_| ())
                        .map_err(|e| categorize_shader_error(&e))
                })
                .clone();

            match outcome {
                Ok(()) => shader_passes_ok += 1,
                Err(cat) => {
                    record_failure(&mut failure_buckets, cat, format!("{id}:{shader_name}"));
                }
            }
        };

        for obj in &scene.objects {
            if let Some(model_path) = obj.image.as_deref()
                && let Some(model_str) = vfs.read_string(model_path)
                && let Ok(model) = parse_json_lenient::<ModelDocument>(&model_str)
                && let Some(mat_str) = vfs.read_string(&model.material)
                && let Ok(mat) = parse_json_lenient::<MaterialDocument>(&mat_str)
            {
                for pass in &mat.passes {
                    if !pass.shader.is_empty() {
                        test_shader(&pass.shader, &pass.combos);
                    }
                }
            }

            for eff_ov in &obj.effects {
                let Some(eff_str) = vfs.read_string(&eff_ov.file) else {
                    continue;
                };
                let Ok(eff_doc) = parse_json_lenient::<EffectDocument>(&eff_str) else {
                    continue;
                };
                for (pi, pass_ref) in eff_doc.passes.iter().enumerate() {
                    let Some(mat_path) = pass_ref.material.as_deref() else {
                        continue;
                    };
                    let Some(mat_str) = vfs.read_string(mat_path) else {
                        continue;
                    };
                    let Ok(mat) = parse_json_lenient::<MaterialDocument>(&mat_str) else {
                        continue;
                    };
                    if let Some(mp) = mat.passes.first() {
                        let mut combos = mp.combos.clone();
                        if let Some(ov_p) = eff_ov.passes.get(pi) {
                            for (k, v) in &ov_p.combos {
                                combos.insert(k.clone(), *v);
                            }
                        }
                        if !mp.shader.is_empty() {
                            test_shader(&mp.shader, &combos);
                        }
                    }
                }
            }
        }
    }

    let unique_shaders_total = unique_shader_results.len();
    let unique_shaders_ok = unique_shader_results.values().filter(|r| r.is_ok()).count();

    let mut top_failures: Vec<FailureBucket> = failure_buckets
        .into_iter()
        .map(|(category, (count, samples))| FailureBucket {
            category,
            count,
            samples,
        })
        .collect();
    top_failures.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.category.cmp(&b.category))
    });
    top_failures.truncate(20);

    Ok(CompatScanReport {
        base_assets_found,
        scenes_scanned: scene_dirs.len(),
        pkgs_total,
        pkgs_ok,
        scenes_json_total,
        scenes_json_ok,
        tex_total,
        tex_ok,
        tex_mp4,
        tex_embedded_image,
        shader_passes_total,
        shader_passes_ok,
        unique_shaders_total,
        unique_shaders_ok,
        pkg_pass_rate_pct: pct(pkgs_ok, pkgs_total),
        tex_pass_rate_pct: pct(tex_ok, tex_total),
        shader_pass_rate_pct: pct(shader_passes_ok, shader_passes_total),
        unique_shader_pass_rate_pct: pct(unique_shaders_ok, unique_shaders_total),
        top_failures,
    })
}

pub fn print_compat_report(report: &CompatScanReport) {
    println!(
        "=== Vitrail Scene Compatibility Scorecard (base_assets={}) ===",
        report.base_assets_found
    );
    println!("Scenes scanned : {}", report.scenes_scanned);
    println!(
        "PKGV archives  : {}/{} ({:.1}%)",
        report.pkgs_ok, report.pkgs_total, report.pkg_pass_rate_pct
    );
    println!(
        "scene.json     : {}/{} ({:.1}%)",
        report.scenes_json_ok,
        report.scenes_json_total,
        pct(report.scenes_json_ok, report.scenes_json_total)
    );
    println!(
        "TEX textures   : {}/{} ({:.1}%) [mp4={}, embedded_img={}]",
        report.tex_ok,
        report.tex_total,
        report.tex_pass_rate_pct,
        report.tex_mp4,
        report.tex_embedded_image
    );
    println!(
        "Shader passes  : {}/{} ({:.1}%)",
        report.shader_passes_ok, report.shader_passes_total, report.shader_pass_rate_pct
    );
    println!(
        "Unique shaders : {}/{} ({:.1}%)",
        report.unique_shaders_ok, report.unique_shaders_total, report.unique_shader_pass_rate_pct
    );

    if report.top_failures.is_empty() {
        println!("\nNo failures recorded!");
    } else {
        println!("\nTop Pareto failure buckets:");
        for (idx, b) in report.top_failures.iter().enumerate() {
            println!(
                "  {:>2}. [{:>4}x] {} (e.g. {})",
                idx + 1,
                b.count,
                b.category,
                b.samples.join(", ")
            );
        }
    }
}
