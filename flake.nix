{
  description = "yuno-web: YU-NO (You Are the One) engine port in Rust/WebAssembly";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/a349d4b3ce421fa2a68b233bf13609665ebf0884";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, flake-utils }:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs { inherit system; };

      # Full Emscripten SDK with wasm_sysroot for WASM linking  
      emsdk = pkgs.emsdk;

      # Full development shell with all tooling
      devShell = pkgs.mkShell {
        name = "yuno-web-dev";

        # Rust toolchain - use rustup from profile for simplicity
        packages = [
          (pkgs.rust-bin.stable.latest.default.override {
            extensions = [ "rust-src" "clippy" "rustfmt" ];
            targets = [ "wasm32-unknown-emscripten" "wasm32-unknown-unknown" ];
          })
          pkgs.wasm-pack
          pkgs.wasm-bindgen-cli
          pkgs.binaryen
        ];

        # Native C toolchain needed for WASM build-deps
        nativeBuildInputs = [
          pkgs.gcc
          emsdk  # Full Emscripten SDK with wasm_sysroot
        ];

        shellHook = ''
          echo "=== yuno-web Development Shell ===" 
          echo ""
          echo "Rustc: $(rustc --version)"
          echo "Wasm-pack: $(wasm-pack --version | head -1)"
          echo "GCC: $(gcc --version 2>/dev/null | head -1)"
          echo "EMSDK: $EMSDK"
          echo ""
          echo "=== Available Commands ===" 
          echo "  cargo build -p ai5-core           # Build native Rust core"
          echo "  wasm-pack build crates/yuno-web --target web \\"
          echo "                           --out-dir ../../web/pkg    # WASM packaging"
        '';
      };

    in
    {
      packages = {
        rust-toolchain = pkgs.rust-bin.stable.latest.default.override {
          extensions = [ "rust-src" "clippy" "rustfmt" ];
          targets = [ "wasm32-unknown-emscripten" "wasm32-unknown-unknown" ];
        };
        emsdk = emsdk;
      };

      devShells = {
        default = devShell;
        ${system} = devShell;
      };
      
      apps = {
        default = pkgs.mkApp {
          name = "yuno-web-dev-shell";
          program = "${devShell}/bin/activate";
          description = "Enter the YU-NO engine development shell";
        };
      };

      # Also expose flake outputs for nix flake show compatibility
      packages.default = pkgs.rust-bin.stable.latest.default.override {
        extensions = [ "rust-src" "clippy" "rustfmt" ];
        targets = [ "wasm32-unknown-emscripten" "wasm32-unknown-unknown" ];
      };
    };
}
