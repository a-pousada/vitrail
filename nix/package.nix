{
  pkgs,
  craneLib,
}:
let
  inherit (pkgs) lib;

  wgslFilter = path: _type: builtins.match ".*\\.wgsl$" path != null;
  src = lib.cleanSourceWith {
    src = ../.;
    filter =
      path: type:
      (wgslFilter path type) || (craneLib.filterCargoSources path type);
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
      rustPlatform.bindgenHook
    ];

    dontUseCmakeConfigure = true;

    buildInputs = runtimeLibs;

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
  inherit vitrail runtimeLibs;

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
