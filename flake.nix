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
            # Native C linker needed for cargo wasm builds (build deps like serde, quote)
            pkgs.gcc
          ];

          shellHook = ''
            echo "yuno-web dev shell: $(rustc --version)"
            echo "Available: gcc $(gcc --version | head -1)"
          '';
        };
      });
}
