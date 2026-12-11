{
  pkgs,
  craneLib,
}:
let
  inherit (pkgs) lib;

  wgslFilter = path: _type: builtins.match ".*\\.wgsl$" path != null;
  cFilter = path: _type: builtins.match ".*\\.c$" path != null;
  brandAssetFilter = path: _type: builtins.match ".*assets/brand/.*\\.png$" path != null;
  src = lib.cleanSourceWith {
    src = ../.;
    filter =
      path: type:
      (wgslFilter path type)
      || (cFilter path type)
      || (brandAssetFilter path type)
      || (craneLib.filterCargoSources path type);
  };

  # Verified Linux runtime & link libraries for vitraild (SCTK + wgpu 30) and
  # vitrail UI (gpui-kit 0.12.0 -> gpui-pre-linux 0.3.15 + gpui-pre-wgpu 0.3.15).
  runtimeLibs = with pkgs; [
    wayland
    libxkbcommon
    vulkan-loader
    libGL
    fontconfig
    freetype
    libxcb
    libx11
    libxcursor
    libxi
    ffmpeg-headless
    sqlite
    libpulseaudio
  ];

  # Libraries linked/wrapped ONLY onto the on-demand vitrail-web-helper binary
  # so vitraild and vitrail stay 0 MB WebKitGTK/GTK4 when no Web wallpaper is active.
  webHelperLibs = with pkgs; [
    glib
    glib-networking
    gtk4
    gtk4-layer-shell
    libsoup_3
    pipewire
    webkitgtk_6_0
    gst_all_1.gstreamer
    gst_all_1.gst-plugins-base
    gst_all_1.gst-plugins-good
    gst_all_1.gst-plugins-bad
    gst_all_1.gst-libav
  ];

  gstPluginPath = lib.makeSearchPathOutput "lib" "lib/gstreamer-1.0" (
    [ pkgs.pipewire ]
    ++ (with pkgs.gst_all_1; [
      gstreamer
      gst-plugins-base
      gst-plugins-good
      gst-plugins-bad
      gst-libav
    ])
  );

  commonArgs = {
    inherit src;
    strictDeps = true;
    pname = "vitrail";
    version = "0.1.0";

    nativeBuildInputs = with pkgs; [
      pkg-config
      cmake
      clang
      mold
      patchelf
      makeWrapper
      vulkan-headers
      rustPlatform.bindgenHook
    ];

    dontUseCmakeConfigure = true;

    buildInputs = runtimeLibs ++ webHelperLibs;

    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER = "${pkgs.clang}/bin/clang";
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER = "${pkgs.clang}/bin/clang";
    RUSTFLAGS = "-C link-arg=-fuse-ld=${pkgs.mold}/bin/mold";
  };

  cargoArtifacts = craneLib.buildDepsOnly commonArgs;

  vitrail = craneLib.buildPackage (
    commonArgs
    // {
      inherit cargoArtifacts;
      doCheck = false;

      postInstall = ''
        install -Dm644 /dev/stdin "$out/share/applications/vitrail.desktop" <<'EOF'
        [Desktop Entry]
        Type=Application
        Name=Vitrail
        Comment=Native Wayland Live Wallpaper Engine
        Exec=vitrail
        Terminal=false
        Categories=Utility;DesktopSettings;
        EOF
      '';

      # Patch ELF DT_RUNPATH directly for dlopen()-loaded Wayland/Vulkan/XKB libs
      # instead of LD_LIBRARY_PATH shell wrappers that leak into child processes.
      postFixup = ''
        rpath="${lib.makeLibraryPath runtimeLibs}:/run/opengl-driver/lib"
        for bin in "$out/bin/vitraild" "$out/bin/vitrail" "$out/bin/vitrailctl"; do
          if [ -f "$bin" ]; then
            patchelf --add-rpath "$rpath" "$bin"
          fi
        done

        if [ -f "$out/bin/vitrail-web-helper" ]; then
          web_rpath="${lib.makeLibraryPath (runtimeLibs ++ webHelperLibs)}:/run/opengl-driver/lib"
          patchelf --add-rpath "$web_rpath" "$out/bin/vitrail-web-helper"
          wrapProgram "$out/bin/vitrail-web-helper" \
            --set GTK_IM_MODULE none \
            --unset GTK_PATH \
            --unset GTK_EXE_PREFIX \
            --prefix GIO_EXTRA_MODULES : "${pkgs.glib-networking}/lib/gio/modules" \
            --prefix GST_PLUGIN_SYSTEM_PATH_1_0 : "${gstPluginPath}"
        fi
      '';

      meta = with lib; {
        description = "Native Rust live wallpaper engine for Wayland/Linux";
        license = licenses.agpl3Plus;
        platforms = platforms.linux;
        mainProgram = "vitrail";
      };
    }
  );
in
{
  inherit
    vitrail
    cargoArtifacts
    runtimeLibs
    webHelperLibs
    gstPluginPath
    ;

  checks = {
    inherit vitrail;

    vitrail-clippy = craneLib.cargoClippy (
      commonArgs
      // {
        inherit cargoArtifacts;
        cargoClippyExtraArgs = "--workspace --all-targets -- --deny warnings";
      }
    );

    vitrail-test = craneLib.cargoTest (
      commonArgs
      // {
        inherit cargoArtifacts;
        SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";
        FONTCONFIG_FILE = pkgs.makeFontsConf {
          fontDirectories = [ pkgs.dejavu_fonts ];
        };
      }
    );

    vitrail-fmt = craneLib.cargoFmt {
      inherit src;
      pname = "vitrail";
      version = "0.1.0";
    };

    vitrail-deny = craneLib.cargoDeny {
      inherit src;
      pname = "vitrail";
      version = "0.1.0";
    };
  };
}
