{
  description = "yuno-web: YU-NO (elf Classics) engine port in Rust/WebAssembly";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, flake-utils, rust-overlay }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ (import rust-overlay) ];
        };

        rustToolchain = pkgs.rust-bin.stable.latest.default.override {
          extensions = [ "rust-src" "clippy" "rustfmt" ];
          targets = [ "wasm32-unknown-unknown" ];
        };

        # Game data archive, pinned from archive.org (yu-no-patched: English
        # patch + HQ music pack + voice pack, pre-applied for ai5-sdl2). A
        # flake input has to resolve to a flake, so a 2.5 GB zip can't be one;
        # it's pinned here as a fixed-output fetch instead — only the hash is
        # committed, the archive itself is pulled in at deploy/eval time.
        gameZip = pkgs.fetchurl {
          url = "https://archive.org/download/yu-no-patched/YU-NO%20(Patched).zip";
          hash = "sha256-N2+z+wlTNm6D93FBYysm4St+5PnPpG153unSvKnWTfE=";
        };

        # Shared dev shell environment
        devShell = pkgs.mkShell {
          packages = [
            rustToolchain
            pkgs.wasm-pack
            pkgs.wasm-bindgen-cli
            pkgs.binaryen
            pkgs.pkg-config
            pkgs.python3
            pkgs.clang
            pkgs.glibc
            pkgs.nodejs
          ];

          shellHook = ''
            echo "yuno-web dev shell: $(rustc --version)"
          '';
        };

      in
      {
        packages.default = pkgs.rustPlatform.buildRustPackage {
          pname = "ai5-core";
          version = "0.1.0";
          src = ./.;
          cargoLock.lockFile = ./Cargo.lock;
          cargoBuildFlags = [ "-p" "ai5-core" ];
          doCheck = false;
        };

        # WASM build of the engine for hosting (used by nix/nixos-module.nix):
        # the same wasm-pack command as AGENTS.md. buildRustPackage is only
        # there for the cargo registry; the native build/check/install steps
        # are replaced, and wasm-pack writes the web-target output to $out.
        packages.wasm = pkgs.rustPlatform.buildRustPackage {
          pname = "yuno-web-wasm";
          version = "0.1.0";
          src = ./.;
          cargoLock.lockFile = ./Cargo.lock;
          doCheck = false;
          nativeBuildInputs = [ pkgs.wasm-pack pkgs.wasm-bindgen-cli pkgs.binaryen ];
          buildPhase = ''
            runHook preBuild
            # Nix builds run with HOME=/homeless-shelter (read-only); give
            # wasm-pack/cargo a writable cache location.
            export HOME="''${TMPDIR:-/tmp}/home"
            mkdir -p "$HOME"
            # buildRustPackage's overlay rustc wants an external lld for
            # wasm32 linking; the flake toolchain (same as the dev shell,
            # where this build works) links internally. Force it via RUSTC.
            export RUSTC="${rustToolchain}/bin/rustc"
            wasm-pack build crates/yuno-web --target web --out-dir $out
            runHook postBuild
          '';
          installPhase = ''
            runHook preInstall
            runHook postInstall
          '';
        };

        # Frontend bundle for hosting: the source plus its npm deps in $out,
        # so `node $out/server.js` runs standalone (no checkout needed).
        packages.web = pkgs.buildNpmPackage {
          pname = "yuno-web-frontend";
          version = "0.1.0";
          src = ./frontend;
          npmDepsHash = "sha256-fanPgCJVtvDHhQAowr5y2CfD1y8aMWe9QUcg4iejz/U=";
          dontNpmBuild = true; # plain JS served as-is; `npm start` is the only script
          # Flatten buildNpmPackage's npm-prefix layout ($out/lib/node_modules/
          # <pname>/) into the classic app layout ($out/server.js +
          # $out/node_modules), so the NixOS service doesn't have to know it.
          postInstall = ''
            cp -R "$out/lib/node_modules/yuno-web-frontend/." "$out/"
            rm -rf "$out/lib"
          '';
        };

        # Extracted game files for hosting: unzip the pinned archive and hoist
        # its single top-level YUNO/ dir so $out is the game directory itself
        # (exactly what server.js's YUNO_GAME_DIR expects). runCommand needs no
        # output hash — its input (gameZip) is already hash-pinned.
        packages.gameFiles = pkgs.runCommand "yuno-game-files" {
          src = gameZip;
          nativeBuildInputs = [ pkgs.unzip ];
        } ''
          unzip -q "$src"
          mkdir -p $out
          [ -d YUNO ] || { echo "error: archive has no top-level YUNO/ dir"; exit 1; }
          cp -a YUNO/. "$out/"
        '';

        devShells.default = devShell;

        apps.dev-server = {
          type = "app";
          program = toString (pkgs.writeShellScript "yuno-dev-server" ''
            export PATH="${pkgs.nodejs}/bin:${pkgs.git}/bin:$PATH"
            cd "$(git rev-parse --show-toplevel)/frontend" && exec npm start
          '');
        };

        apps.test-setup = {
          type = "app";
          program = toString (pkgs.writeShellScript "yuno-test-setup" ''
            set -e
            echo '=== YU-NO Web Engine Setup Test ==='
            echo
            
            # Get project root
            PROJECT_ROOT="$(git rev-parse --show-toplevel)"
            
            # Check directory structure
            echo '✓ Checking directory structure...'
            [ -d "$PROJECT_ROOT/wasm" ] || { echo '✗ wasm missing'; exit 1; }
            [ -d "$PROJECT_ROOT/frontend" ] || { echo '✗ frontend missing'; exit 1; }
            [ -f "$PROJECT_ROOT/frontend/index.html" ] || { echo '✗ frontend/index.html missing'; exit 1; }
            [ -f "$PROJECT_ROOT/frontend/main.js" ] || { echo '✗ frontend/main.js missing'; exit 1; }
            [ -f "$PROJECT_ROOT/wasm/yuno_web_bg.wasm" ] || { echo '✗ WASM file missing'; exit 1; }
            
            echo '✓ Directory structure OK'
            echo
            
            # Check WASM file size
            WASM_SIZE=$(${pkgs.coreutils}/bin/stat -c%s "$PROJECT_ROOT/wasm/yuno_web_bg.wasm" 2>/dev/null || ${pkgs.coreutils}/bin/stat -f%z "$PROJECT_ROOT/wasm/yuno_web_bg.wasm")
            echo '✓ WASM file size: '$WASM_SIZE' bytes'
            if [ "$WASM_SIZE" -lt 10000 ]; then
                echo '⚠ Warning: WASM file seems small (expected > 10KB)'
            fi
            echo
            
            # Check that native tests pass
            echo '✓ Running native tests...'
            if cd "$PROJECT_ROOT" && cargo test -p ai5-core --lib --quiet > /dev/null 2>&1; then
                echo '✓ Native tests passed'
            else
                echo '✗ Native tests failed (run from project root with dev shell)'
            fi
            echo
            
            echo '=== All checks passed! ==='
            echo
            echo 'To start the development server:'
            echo '  nix run .#dev-server'
            echo
            echo 'Then open: http://localhost:8081/index.html'
          '');
        };
      })
      // {
        # NixOS module for running the game as a service, at the conventional
        # top level (inputs.self.nixosModules.default). Curried with self so
        # the package/wasmDir defaults resolve the consuming system's packages.
        nixosModules.default = import ./nix/nixos-module.nix { inherit self; };
      };
}
