{
  description = "yuno-web: YU-NO (You Are the One) engine port in Rust/WebAssembly";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/a349d4b3ce421fa2a68b233bf13609665ebf0884";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay.url = "github:oxalica/rust-overlay/4740c1e9f7ac4f135d7944780e1e891f5605a9cd";
  };

  outputs = { self, nixpkgs, flake-utils, rust-overlay }:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs { inherit system; overlays = [rust-overlay]; };

      # Rust toolchain with WASM target support
      rustToolchain = pkgs.rust-bin.stable.latest.default.override {
        extensions = [ "rust-src" "clippy" "rustfmt" ];
        targets = [ "wasm32-unknown-emscripten" "wasm32-unknown-unknown" ];
      };

      # Full Emscripten SDK with wasm_sysroot for WASM linking
      emsdk = pkgs.emsdk;

      # Native Rust library (pure Rust core, no wasm-bindgen)
      ai5-core-native = pkgs.buildRustPackage {
        pname = "ai5-core";
        version = "0.1.0";
        src = ./.;
        cargoLock.lockFile = ./Cargo.lock;
        cargoBuildFlags = [ "-p" "ai5-core" ];
        doCheck = false;

        # Exclude WASM target since this is native-only
        RUSTFLAGS = ["--target=x86_64-unknown-linux-gnu"];
      };

      # WASM-enabled Rust library (for browser deployment)
      yuno-web-wasm = pkgs.buildRustPackage {
        pname = "yuno-web";
        version = "0.1.0";
        src = ./crates/yuno-web;
        cargoLock.lockFile = ./Cargo.lock;
        
        # Use Emscripten SDK for WASM toolchain (provides wasm_sysroot)
        nativeBuildInputs = [ 
          emsdk 
          pkgs.stdenv.cc.libc 
          pkgs.glibc
          pkgs.pkg-config
        ];
        
        doCheck = false;

        # Build for wasm32-unknown-emscripten target
        RUSTFLAGS = ["--target=wasm32-unknown-emscripten"];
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
          echo "  nix build .#ai5-core              # Build native Rust core (~300MB)"
          echo "  nix build .#yuno-web-wasm         # Build WASM package (~250KB)"
          echo "  wasm-pack build crates/yuno-web --target web \\"
          echo "                           --out-dir ../../web/pkg    # Alternative"
        '';
      };

    in
    {
      # Main packages output - simple names without system prefix
      packages = {
        ai5-core = ai5-core-native;
        yuno-web-wasm = yuno-web-wasm;
        default = ai5-core-native;  # Default is native build
      };

      # LegacyPackages for backward compatibility with standard nix build syntax
      legacyPackages.${system} = {
        ai5-core = ai5-core-native;
        yuno-web-wasm = yuno-web-wasm;
        default = ai5-core-native;
      };

      # Development shell
      devShells = {
        default = devShell;
        ${system} = devShell;
      };
      
      # Apps for easy activation
      apps = {
        default = pkgs.mkApp {
          name = "yuno-web-dev-shell";
          program = "${devShell}/bin/activate";
          description = "Enter the YU-NO engine development shell";
        };
      };
    };
}
