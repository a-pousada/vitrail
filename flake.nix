{
  description = "Vitrail — Native Rust live wallpaper engine for Wayland/Linux (AGPL-3.0)";

  nixConfig = {
    extra-substituters = [ "https://vitrail.cachix.org" ];
    extra-trusted-public-keys = [
      "vitrail.cachix.org-1:uRUKhVSpnBR0igdbR9MSzrBqFE2+qwwfbMNAOfLSIFo="
    ];
  };

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      crane,
      rust-overlay,
    }:
    let
      supportedSystems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems =
        f:
        nixpkgs.lib.genAttrs supportedSystems (
          system:
          let
            pkgs = import nixpkgs {
              inherit system;
              overlays = [ rust-overlay.overlays.default ];
            };
            rustToolchain = pkgs.rust-bin.stable.latest.default.override {
              extensions = [
                "rust-src"
                "rust-analyzer"
                "clippy"
                "rustfmt"
              ];
            };
            craneLib = (crane.mkLib pkgs).overrideToolchain rustToolchain;
          in
          f {
            inherit
              pkgs
              system
              rustToolchain
              craneLib
              ;
          }
        );
    in
    {
      packages = forAllSystems (
        {
          pkgs,
          craneLib,
          ...
        }:
        let
          built = import ./nix/package.nix {
            inherit pkgs craneLib;
          };
        in
        {
          default = built.vitrail;
          vitrail = built.vitrail;
          vitrail-daemon = built.vitrail-daemon;
          deps = built.cargoArtifacts;
        }
      );

      checks = forAllSystems (
        {
          pkgs,
          craneLib,
          ...
        }:
        let
          built = import ./nix/package.nix {
            inherit pkgs craneLib;
          };
        in
        built.checks
      );

      devShells = forAllSystems (
        {
          pkgs,
          rustToolchain,
          craneLib,
          ...
        }:
        let
          built = import ./nix/package.nix {
            inherit pkgs craneLib;
          };
        in
        {
          default = pkgs.mkShell {
            packages =
              [
                rustToolchain
                pkgs.cargo-deny
                pkgs.cargo-nextest
                pkgs.pkg-config
                pkgs.cmake
                pkgs.clang
                pkgs.mold
                pkgs.patchelf
                pkgs.desktop-file-utils
                pkgs.rustPlatform.bindgenHook
                pkgs.vulkan-headers
                pkgs.vulkan-tools
                pkgs.wayland-utils
              ]
              ++ built.runtimeLibs
              ++ built.webHelperLibs;

            LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
            CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER = "${pkgs.clang}/bin/clang";
            CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER = "${pkgs.clang}/bin/clang";
            RUSTFLAGS = "-C link-arg=-fuse-ld=${pkgs.mold}/bin/mold";
            LD_LIBRARY_PATH = "${pkgs.lib.makeLibraryPath (built.runtimeLibs ++ built.webHelperLibs)}:/run/opengl-driver/lib";
            GIO_EXTRA_MODULES = "${pkgs.glib-networking}/lib/gio/modules";
            GST_PLUGIN_SYSTEM_PATH_1_0 = built.gstPluginPath;
          };
        }
      );

      homeManagerModules.default = import ./nix/hm-module.nix { inherit self; };
      hmModules.default = self.homeManagerModules.default;
    };
}
