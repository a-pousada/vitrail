fn main() {
    println!("cargo:rustc-check-cfg=cfg(vitrail_vk_video_zerocopy)");
    println!("cargo:rerun-if-changed=src/vk_video_shim.c");

    #[cfg(target_os = "linux")]
    {
        let Ok(avutil) = pkg_config::Config::new()
            .cargo_metadata(false)
            .probe("libavutil")
        else {
            println!(
                "cargo:warning=libavutil pkg-config not found; Vulkan video zero-copy disabled"
            );
            return;
        };

        let mut build = cc::Build::new();
        build.file("src/vk_video_shim.c").std("c99").warnings(false);
        for inc in &avutil.include_paths {
            build.include(inc);
        }
        if let Ok(vk_inc) = pkg_config::Config::new()
            .cargo_metadata(false)
            .probe("vulkan")
        {
            for inc in &vk_inc.include_paths {
                build.include(inc);
            }
        }

        if build.try_compile("vitrail_vk_video_shim").is_ok() {
            println!("cargo:rustc-cfg=vitrail_vk_video_zerocopy");
        } else {
            println!(
                "cargo:warning=vulkan-headers or hwcontext_vulkan.h unavailable; building without Vulkan zero-copy video bridge"
            );
        }
    }
}
