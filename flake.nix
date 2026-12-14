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

      # Rust toolchain with WASM target support
      rustToolchain = pkgs.rust-bin.stable.latest.default.override {
        extensions = [ "rust-src" "clippy" "rustfmt" ];
        targets = [ "wasm32-unknown-emscripten" "wasm32-unknown-unknown" ];
      };

      # Full Emscripten SDK with wasm_sysroot for WASM linking
      emsdk = pkgs.emsdk;

      # Native Rust library (no wasm-bindgen, pure Rust core)
      ai5-core-native = pkgs.buildRustPackage {
        pname = "ai5-core";
        version = "0.1.0";
        src = ./.;
        cargoLock.lockFile = ./Cargo.lock;
        cargoBuildFlags = [ "-p" "ai5-core" ];
        doCheck = false;
      };

      # WASM-enabled Rust library (for browser deployment)
      ai5-core-wasm = pkgs.buildRustPackage {
        pname = "yuno-web";
        version = "0.1.0";
        src = ./crates/yuno-web;
        cargoLock.lockFile = ./Cargo.lock;
        # Use emsdk's Emscripten toolchain for WASM linking
        nativeBuildInputs = [ 
          emsdk 
          pkgs.stdenv.cc.libc 
          pkgs.glibc 
        ];
        doCheck = false;
      };

      # Full development shell with all tooling
      devShell = pkgs.mkShell {
        name = "yuno-web-dev";

        # Rust toolchain
        packages = [
          rustToolchain
          pkgs.wasm-pack
          pkgs.wasm-bindgen-cli
          pkgs.binaryen
        ];

        # Native C toolchain needed for WASM build-deps (serde, quote, proc-macro2)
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
          echo "Emscripten SDK: $EMSDK"
          echo ""
          echo "=== Available Commands ===" 
          echo "  cargo build -p ai5-core       # Build native Rust core"
          echo "  wasm-pack build crates/yuno-web --target web \\"
          echo "                           --out-dir ../../web/pkg    # Build WASM package"
          echo "  ls web/pkg/*.wasm             # Verify WASM output"
          echo "  open web/index.html            # Test in browser (if supported)"
        '';
      };

    in
    {
      packages.default = ai5-core-native;
      devShells.default = devShell;
      
      apps.yuno-web = pkgs.mkApp {
        type = "program";
        name = "yuno-web-dev-shell";
        program = "${devShell}/bin/activate";
        description = "Enter the YU-NO engine development shell with all tooling";
      };
    };
}
