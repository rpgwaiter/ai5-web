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

      # Full development shell with all tooling
      devShell = pkgs.mkShell {
        name = "yuno-web-dev";

        # Rust toolchain - use rustup package
        packages = [
          pkgs.rustup
          pkgs.wasm-pack
          pkgs.wasm-bindgen-cli
          pkgs.binaryen
        ];

        # Native C toolchain for WASM linking
        nativeBuildInputs = [
          pkgs.gcc
          pkgs.lld  # LLVM linker for WASM
          pkgs.libcxx  # C++ standard library (needed by some WASM deps)
        ];

        shellHook = ''
          echo "=== yuno-web Development Shell ===" 
          echo ""
          echo "Rustc: $(rustc --version)"
          echo "Wasm-pack: $(wasm-pack --version | head -1)"
          echo "GCC: $(gcc --version 2>/dev/null | head -1)"
          echo ""
          echo "=== Available Commands ===" 
          echo "  cargo build -p ai5-core           # Build native Rust core"
          echo "  wasm-pack build crates/yuno-web --target web \\"
          echo "                           --out-dir ../../web/pkg    # WASM packaging"
        '';
      };

      # Native Rust library using rustPlatform.buildRustPackage (available in nixpkgs)
      ai5-core-native = pkgs.rustPlatform.buildRustPackage {
        name = "ai5-core";
        src = ./.;
        cargoHash = null;  # Let Cargo.lock drive dependency resolution
        buildInputs = [
          pkgs.pkg-config
        ];
        nativeBuildInputs = [
          pkgs.gcc
        ];
      };

      # WASM-enabled Rust library using rustPlatform.buildRustPackage
      yuno-web-wasm = pkgs.rustPlatform.buildRustApplication {
        name = "yuno-web";
        src = ./crates/yuno-web;
        
        buildInputs = [
          pkgs.wasm-pack
          pkgs.lld
          pkgs.libcxx
          pkgs.emsdk  # Emscripten for wasm32-unknown-emscripten target
        ];

        cargoHash = null;
      };

    in
    {
      # Main packages for nix build .#ai5-core syntax
      packages = {
        ai5-core = ai5-core-native;
        yuno-web-wasm = yuno-web-wasm;
        default = ai5-core-native;  # Default is native build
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
    };
}
