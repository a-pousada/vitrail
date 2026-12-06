use std::collections::HashSet;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_LIBDIR");

    // CRITICAL LINK ORDER: gtk4-layer-shell MUST appear before gtk-4 / libwayland-client
    // in DT_NEEDED so its Wayland proxy interposer hooks wl_proxy_marshal_flags reliably.
    let packages = [
        "gtk4-layer-shell-0",
        "webkitgtk-6.0",
        "javascriptcoregtk-6.0",
        "gtk4",
    ];

    let output = Command::new("pkg-config")
        .arg("--libs-only-L")
        .arg("--libs-only-l")
        .args(packages)
        .output()
        .expect("failed to invoke pkg-config for vitrail-web-helper");

    if !output.status.success() {
        panic!(
            "pkg-config failed for {:?}: {}",
            packages,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let flags = String::from_utf8(output.stdout).expect("pkg-config stdout must be UTF-8");
    let mut seen_dirs = HashSet::new();
    let mut seen_libs = HashSet::new();
    let mut ordered_libs = Vec::new();

    for token in flags.split_whitespace() {
        if let Some(dir) = token.strip_prefix("-L") {
            if seen_dirs.insert(dir.to_string()) {
                println!("cargo:rustc-link-search=native={dir}");
            }
        } else if let Some(lib) = token.strip_prefix("-l")
            && seen_libs.insert(lib.to_string())
        {
            ordered_libs.push(lib.to_string());
        }
    }

    // Ensure gtk4-layer-shell is emitted first regardless of pkg-config deduplication order.
    if let Some(pos) = ordered_libs.iter().position(|l| l == "gtk4-layer-shell") {
        let lib = ordered_libs.remove(pos);
        ordered_libs.insert(0, lib);
    }

    for lib in ordered_libs {
        println!("cargo:rustc-link-lib={lib}");
    }
}
