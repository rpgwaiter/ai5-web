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
#     gameDir = "/var/lib/yuno-web/game";    # the Games/YUNO contents
#     audioDir = "/var/lib/yuno-web/audio";  # optional: audio_extract output
#   };
#
# Game files are never part of this repo or the Nix store: gameDir points at
# a directory on disk that the service user can read (chown/chgrp it to the
# service user, or set user/group to your own account). Without gameDir the
# page loads but has no archives to stream; without audioDir there is no
# BGM/SE; cursor images are optional and the page falls back to the system
# pointer.

{ self }:
{ config, lib, pkgs, ... }:

let
  cfg = config.services.yuno-web;
  # The flake's web/wasm packages for the system doing the evaluation.
  webPackage = self.packages.${pkgs.stdenv.hostPlatform.system}.web;
  wasmPackage = self.packages.${pkgs.stdenv.hostPlatform.system}.wasm;
in
{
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

    gameDir = lib.mkOption {
      type = lib.types.path;
      description = "Directory with the game files (the Games/YUNO contents: MES.ARC, DATA.ARC, BG.ARC, FLAG00-99, optional VOICE_A/B/C and msgothic.ttc). Must be readable by the service user.";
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
      description = "Address the HTTP and WebSocket servers bind (0.0.0.0 by default, as the dev server does).";
    };

    port = lib.mkOption {
      type = lib.types.port;
      default = 8081;
      description = "HTTP port: the page, /wasm, /audio, /voice, and the game-files version API.";
    };

    wsPort = lib.mkOption {
      type = lib.types.port;
      default = 8082;
      description = "WebSocket port: game-file listing and binary streaming.";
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
    users.groups.${cfg.group} = lib.mkIf cfg.enable { };

    systemd.services.yuno-web = lib.mkIf cfg.enable {
      description = "YU-NO web game server";
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ];

      # server.js reads these; unset ones fall back to the in-repo layout
      # (frontend/server.js), which does not exist in the store.
      environment = {
        YUNO_GAME_DIR = cfg.gameDir;
        WASM_DIR = cfg.wasmDir;
        PORT = toString cfg.port;
        WS_PORT = toString cfg.wsPort;
        HOST = cfg.host;
      } // lib.optionalAttrs (cfg.audioDir != null) {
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
  };
}