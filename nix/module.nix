# NixOS module: host the YU-NO web game as a systemd service.
#
# The flake exposes this as nixosModules.default, curried with the flake
# itself so the package/wasmDir defaults resolve the consuming system's
# web/wasm packages automatically:
#
#   nixosConfigurations.host = nixpkgs.lib.nixosSystem {
#     modules = [ inputs.self.nixosModules.default ];
#   };
#
#   services.yuno-web = {
#     enable = true;
#     audioDir = "/var/lib/yuno-web/audio";  # optional: audio_extract output
#     enableNginx = true;                    # optional: nginx reverse proxy
#   };
#
# Game files come from the pinned archive.org zip (flake packages.gameFiles,
# a fixed-output fetch — the zip itself is never committed), extracted into
# the Nix store and served read-only. Set gameDir to a directory on disk to
# override that (chown/chgrp it to the service user, or set user/group to
# your own account). Without any game files the page loads but has no
# archives to stream; without audioDir there is no BGM/SE; cursor images are
# optional and the page falls back to the system pointer.
{self}: {
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.services.yuno-web;
  # The flake's web/wasm/game-files packages for the system doing the evaluation.
  webPackage = self.packages.${pkgs.stdenv.hostPlatform.system}.web;
  wasmPackage = self.packages.${pkgs.stdenv.hostPlatform.system}.wasm;
  gameFilesPackage = self.packages.${pkgs.stdenv.hostPlatform.system}.gameFiles;
in {
  options.services.yuno-web = {
    enable = lib.mkEnableOption "the YU-NO web game server (frontend + WASM engine)";

    package = lib.mkOption {
      type = lib.types.package;
      default = webPackage;
      description = "Frontend bundle whose store path contains server.js, the static page, and node_modules (flake packages.web by default).";
      example = lib.literalExpression "inputs.self.packages.x86_64-linux.web";
    };

    wasmDir = lib.mkOption {
      type = lib.types.path;
      default = wasmPackage;
      description = "Directory with the wasm-pack output (yuno_web.js, yuno_web_bg.wasm), served at /wasm (flake packages.wasm by default).";
    };

    gameFilesPackage = lib.mkOption {
      type = lib.types.package;
      default = gameFilesPackage;
      description = "Game files package, extracted from the pinned archive.org zip (flake packages.gameFiles by default: MES.ARC, DATA.ARC, BG.ARC, FLAG00-99, VOICE_A/B/C). Store paths are world-readable, so the service user needs no special setup.";
      example = lib.literalExpression "inputs.self.packages.x86_64-linux.gameFiles";
    };

    gameDir = lib.mkOption {
      type = lib.types.nullOr lib.types.path;
      default = null;
      description = "Optional explicit directory with the game files, overriding gameFilesPackage (e.g. a local Games/YUNO checkout). Must be readable by the service user.";
      example = "/var/lib/yuno-web/game";
    };

    audioDir = lib.mkOption {
      type = lib.types.nullOr lib.types.path;
      default = null;
      description = "Optional: directory of pre-extracted BGM/SE WAVs (audio_extract output), served at /audio. Null disables BGM/SE.";
      example = "/var/lib/yuno-web/audio";
    };

    host = lib.mkOption {
      type = lib.types.str;
      default = "0.0.0.0";
      description = ''
        Address the server binds (0.0.0.0 by default, as the dev server does).
        When enableNginx is true the node server always binds 127.0.0.1 and
        nginx listens on nginxHttpPort instead.
      '';
    };

    port = lib.mkOption {
      type = lib.types.port;
      default = 8081;
      description = "HTTP port: the page, /wasm, /audio, /voice, and the game-files version API. With enableNginx this is nginx's backend, not the public port.";
    };

    enableNginx = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Front the site with nginx. The node server then binds 127.0.0.1
        only and nginx listens on nginxHttpPort; the game-files WebSocket
        lives at /ws on that same port (the node server upgrades the HTTP
        server there), so a single proxy location covers page and WS.
      '';
    };

    nginxHttpPort = lib.mkOption {
      type = lib.types.port;
      default = 80;
      description = "Port nginx listens on when enableNginx is true.";
    };

    user = lib.mkOption {
      type = lib.types.str;
      default = "yuno-web";
      description = "User the server runs as; needs read access to gameDir (and audioDir).";
    };

    group = lib.mkOption {
      type = lib.types.str;
      default = "yuno-web";
      description = "Group the server runs as.";
    };
  };

  config = {
    users.users.${cfg.user} = lib.mkIf cfg.enable {
      isSystemUser = true;
      group = cfg.group;
    };
    users.groups.${cfg.group} = lib.mkIf cfg.enable {};

    systemd.services.yuno-web = lib.mkIf cfg.enable {
      description = "YU-NO web game server";
      wantedBy = ["multi-user.target"];
      after = ["network.target"];

      # server.js reads these; unset ones fall back to the in-repo layout
      # (frontend/server.js), which does not exist in the store.
      environment =
        {
          YUNO_GAME_DIR =
            if cfg.gameDir != null
            then cfg.gameDir
            else cfg.gameFilesPackage;
          WASM_DIR = cfg.wasmDir;
          PORT = toString cfg.port;
          # With nginx in front the server binds localhost only; nginx
          # proxies everything, including the /ws upgrade.
          HOST =
            if cfg.enableNginx
            then "127.0.0.1"
            else cfg.host;
        }
        // lib.optionalAttrs (cfg.audioDir != null) {
          AUDIO_DIR = cfg.audioDir;
        };

      serviceConfig = {
        ExecStart = "${pkgs.nodejs}/bin/node ${cfg.package}/server.js";
        Restart = "on-failure";
        RestartSec = 3;
        User = cfg.user;
        Group = cfg.group;
        # The server only reads game files; it writes nothing.
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        PrivateTmp = true;
      };
    };

    # One proxy location covers the page and the /ws WebSocket upgrade
    # (proxyWebsockets sets the Upgrade/Connection headers).
    services.nginx = lib.mkIf cfg.enableNginx {
      enable = lib.mkDefault true;
      virtualHosts."yuno-web" = lib.mkIf cfg.enable {
        listen = [{ addr = "0.0.0.0"; port = cfg.nginxHttpPort; }];
        locations."/" = {
          proxyPass = "http://127.0.0.1:${toString cfg.port}";
          proxyWebsockets = true;
        };
      };
    };
  };
}
