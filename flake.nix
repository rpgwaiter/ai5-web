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

      # Provide a package that works with nix develop, not nix build
      # For nix build .#ai5-core, we provide documentation
      ai5-core-native = pkgs.stdenv.mkDerivation {
        name = "ai5-core";
        
        buildInputs = [];
        
        nativeBuildInputs = [
          pkgs.makeWrapper
        ];

        src = ./.;
        
        buildPhase = ''
          mkdir -p $out
      
          # Create a README explaining how to use ai5-core
          cat > $out/README.txt << 'EOF'
To use ai5-core, enter the development shell and run:

  nix develop .
  cargo build -p ai5-core --release

The native Rust core is built using cargo inside the dev shell.
See web/STATUS.md for WASM packaging instructions.

This package provides:
- Cargo.lock (dependency lockfile)
- Source reference files (in src/)
EOF
      
          if [ -f "./Cargo.lock" ]; then
            cp ./Cargo.lock $out/
            echo "Copied Cargo.lock to $out/"
          fi
      
          # Copy source files for reference
          mkdir -p $out/src
          find crates/ai5-core -type f ! -name "*.rs.bak" 2>/dev/null | while read file; do
            if [ -f "$file" ]; then
              mkdir -p "$(dirname $out/$file)"
              cp --parents "$file" "$out/" 2>/dev/null || true
            fi
          done
      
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
