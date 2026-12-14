{
  description = "yuno-web: YU-NO engine port in Rust/WebAssembly";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/a349d4b3ce421fa2a68b233bf13609665ebf0884";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, flake-utils }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs { inherit system; };

        rustToolchain = pkgs.rust-bin.stable.latest.default.override {
          extensions = [ "rust-src" "clippy" "rustfmt" ];
          targets = [ "wasm32-unknown-unknown" ];
        };
      in
      {
        devShells.default = pkgs.mkShell {
          packages = [
            rustToolchain
            pkgs.wasm-pack
            pkgs.wasm-bindgen-cli
            pkgs.binaryen
            # Native C compiler needed for WASM build-deps (serde, quote, etc.)
            pkgs.gcc
            # Emscripten SDK for WASM toolchain
          ];

          shellHook = ''
            echo "=== yuno-web dev shell ===" 
            echo "Rustc: $(rustc --version)"
            echo "GCC: $(gcc --version 2>/dev/null | head -1)"
          '';
        };
      });
}
