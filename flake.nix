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

        packages = [
          pkgs.wasm-pack
          pkgs.wasm-bindgen-cli
          pkgs.binaryen
        ];

        nativeBuildInputs = [
          pkgs.gcc
          pkgs.lld
          pkgs.libcxx
        ];

        shellHook = ''
          echo "=== yuno-web Development Shell ===" 
          echo ""
          echo "Rustc: $(rustc --version)"
          echo "Wasm-pack: $(wasm-pack --version | head -1)"
          echo "GCC: $(gcc --version 2>/dev/null | head -1)"
          echo ""
          echo "=== Available Commands ===" 
          echo "  cargo build -p ai5-core           # Build native Rust core (inside shell)"
          echo "  cargo test -p ai5-core            # Run tests (inside shell)"
          echo "  wasm-pack build crates/yuno-web --target web \"\n          echo "                           --out-dir ../../web/pkg    # WASM packaging"
        '';
      };

      # Provide source reference and Cargo.lock for dependency resolution
      # Note: Rust library building requires cargo which is not available in the Nix sandbox.
      # To build the native Rust library, enter the development shell first:
      #   nix develop . && cargo build -p ai5-core --release
      # Then copy the result to a package location or use with WASM packaging via wasm-pack
      
      ai5-core-native = pkgs.stdenv.mkDerivation {
        name = "ai5-core";
        
        buildInputs = [];
        
        nativeBuildInputs = [
          pkgs.makeWrapper
        ];

        src = ./.;
        
        buildPhase = ''
          mkdir -p $out/lib
      
          # Copy Cargo.lock for dependency resolution
          if [ -f "./Cargo.lock" ]; then
            cp ./Cargo.lock $out/
            echo "Copied Cargo.lock to $out/"
          fi
      
          # Copy source files for reference
          find crates -name "*.rs" 2>/dev/null | while read file; do
            if [ -f "$file" ]; then
              mkdir -p "$(dirname $out/$file)"
              cp --parents "$file" "$out/" 2>/dev/null || true
            fi
          done
      
          # Copy build artifacts if they exist (built inside dev shell)
          if [ -d "./target/x86_64-unknown-linux-gnu/release/libai5_core*" ]; then
            mkdir -p $out/lib
            cp target/x86_64-unknown-linux-gnu/release/*.rlib $out/lib/ 2>/dev/null || true
            cp target/x86_64-unknown-linux-gnu/release/*.so* $out/lib/ 2>/dev/null || true
          fi
      
          echo ""
          echo "Result contents:"
          ls -laR $out/ | head -50
        '';

        installPhase = ''
          # Nothing additional to do
        '';
      
        doCheck = false;
      };

    in
    {
      # Main packages for nix build .#ai5-core syntax
      packages = {
        ai5-core = ai5-core-native;
        default = ai5-core-native;
      };

      devShells.default = devShell;
      
      apps = {
        default = pkgs.mkApp {
          name = "yuno-web-dev-shell";
          program = "${devShell}/bin/activate";
          description = "Enter the YU-NO engine development shell";
        };
      };
    };
}
