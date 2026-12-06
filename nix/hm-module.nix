{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.vitrail;
  tomlFormat = pkgs.formats.toml { };
in
{
  options.services.vitrail = {
    enable = lib.mkEnableOption "Vitrail live wallpaper daemon (vitraild)";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.vitrail;
      description = "Vitrail package providing vitraild, vitrail, and vitrailctl.";
    };

    systemdTarget = lib.mkOption {
      type = lib.types.str;
      default = "graphical-session.target";
      description = "Systemd user target to bind vitraild.service to.";
    };

    extraArgs = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Extra CLI arguments passed to vitraild.";
    };

    settings = lib.mkOption {
      type = tomlFormat.type;
      default = { };
      description = "Declarative active.toml configuration written to ~/.config/vitrail/active.toml.";
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ];

    xdg.configFile."vitrail/active.toml" = lib.mkIf (cfg.settings != { }) {
      source = tomlFormat.generate "vitrail-active.toml" cfg.settings;
    };

    systemd.user.services.vitraild = {
      Unit = {
        Description = "Vitrail Wayland Live Wallpaper Daemon";
        PartOf = [ cfg.systemdTarget ];
        After = [ cfg.systemdTarget ];
      };

      Service = {
        ExecStart = lib.concatStringsSep " " (
          [ "${cfg.package}/bin/vitraild" ] ++ cfg.extraArgs
        );
        Restart = "on-failure";
        RestartSec = 2;
      };

      Install = {
        WantedBy = [ cfg.systemdTarget ];
      };
    };
  };
}
