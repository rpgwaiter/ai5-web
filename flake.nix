{
  description = "yuno-web: YU-NO (You Are the One) engine port in Rust/WebAssembly";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, flake-utils }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs {
          inherit system;
        };

        rustToolchain = pkgs.rust-bin.stable.latest.default.override {
          extensions = [ "rust-src" "clippy" "rustfmt" ];
          targets = [ "wasm32-unknown-unknown" ];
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

        devShells.default = pkgs.mkShell {
          packages = [
            rustToolchain
            pkgs.wasm-pack
            pkgs.wasm-bindgen-cli
            pkgs.binaryen
            pkgs.pkg-config
            pkgs.python3
            # Native C toolchain needed for WASM build-deps (serde, quote, etc.)
            pkgs.gcc
            # Full Emscripten SDK for linking WASM modules
            pkgs.emsdk
          ];

          shellHook = ''
            echo "=== yuno-web dev shell ===" 
            echo "Rustc: $(rustc --version)"
            echo "GCC: $(gcc --version 2>/dev/null | head -1)"
            if [ -f "$EMSDK/emsdk_env.sh" ]; then
              source "$EMSDK/emsdk_env.sh" || true
              echo "EMSDK activated at: $EMSDK"
            fi
          '';
        };
      });
}
