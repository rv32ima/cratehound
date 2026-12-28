self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.cratehound;
  tomlFormat = pkgs.formats.toml { };
  configFile = tomlFormat.generate "cratehound.toml" cfg.settings;
in
{
  options.services.cratehound = {
    enable = lib.mkEnableOption "cratehound Lidarr <-> slskd + tiddl bridge";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.cratehound;
      description = "The cratehound package to run.";
    };

    user = lib.mkOption {
      type = lib.types.str;
      default = "lidarr";
      description = "User account under which cratehound runs.";
    };

    group = lib.mkOption {
      type = lib.types.str;
      default = "lidarr";
      description = "Group under which cratehound runs.";
    };

    dataDir = lib.mkOption {
      type = lib.types.path;
      default = "/var/lib/cratehound";
      description = "State directory for SQLite index and tiddl auth.";
    };

    settings = lib.mkOption {
      type = tomlFormat.type;
      default = { };
      description = "TOML configuration written to cratehound.toml.";
    };
  };

  config = lib.mkIf cfg.enable {
    services.cratehound.settings = {
      database.path = lib.mkDefault "${cfg.dataDir}/cratehound.db";
      tidal.tiddl_path = lib.mkDefault "${cfg.dataDir}/tiddl";
    };

    systemd.tmpfiles.settings."10-cratehound" = {
      "${cfg.dataDir}".d = {
        inherit (cfg) user group;
        mode = "0700";
      };
      "${cfg.dataDir}/tiddl".d = {
        inherit (cfg) user group;
        mode = "0700";
      };
    };

    systemd.services.cratehound = {
      description = "cratehound - rate-limit-safe Lidarr <-> slskd + tiddl bridge";
      wantedBy = [ "multi-user.target" ];
      after = [
        "network-online.target"
        "lidarr.service"
        "slskd.service"
      ];
      wants = [ "network-online.target" ];

      serviceConfig = {
        Type = "simple";
        User = cfg.user;
        Group = cfg.group;
        ExecStart = "${cfg.package}/bin/cratehound --config ${configFile}";
        Restart = "on-failure";
        RestartSec = "10s";
        UMask = "0002";

        CapabilityBoundingSet = "";
        NoNewPrivileges = true;
        ProtectHome = true;
        ProtectClock = true;
        ProtectKernelLogs = true;
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectControlGroups = true;
        RestrictSUIDSGID = true;
        RemoveIPC = true;
        ProtectHostname = true;
        ProtectProc = "invisible";
        RestrictNamespaces = true;
        RestrictRealtime = true;
        LockPersonality = true;
        SystemCallArchitectures = "native";
      };
    };
  };
}
