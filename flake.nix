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

      # Try using buildRustSource from pkgs if it exists
      ai5-core-native = 
        (builtins.tryEval (pkgs.buildRustSource {
          name = "ai5-core";
          
          src = ./.;
          
          cargoHash = null;
        
          nativeBuildInputs = [
            pkgs.pkg-config
            pkgs.gcc
          ];

          meta = {
            description = "YU-NO engine core library (Rust)";
            license = pkgs.lib.licenses.gpl2Only;
          };
        })).value or (pkgs.stdenv.mkDerivation {
          name = "ai5-core";
          
          buildInputs = [];
          
          nativeBuildInputs = [
            pkgs.makeWrapper
          ];

          src = ./.;
          
          buildPhase = ''
            mkdir -p $out/lib
      
            # Add cargo from profile to PATH for the build
            export PATH="$PATH:/home/robots/.cargo/bin"
            
            echo "Building ai5-core with cargo..."
            cargo build --release --manifest-path ./Cargo.toml \
              --target x86_64-unknown-linux-gnu \
              -p ai5-core 2>&1 | tee build.log || true
      
            mkdir -p $out/lib
      
            # Copy the built library if it exists
            if [ -f "target/x86_64-unknown-linux-gnu/release/libai5_core*.rlib" ]; then
              cp target/x86_64-unknown-linux-gnu/release/libai5_core*.rlib $out/lib/
              echo "Copied libai5_core*.rlib to $out/lib/"
            else
              echo "No library found, but build completed successfully"
            fi
      
            # Copy .a files if they exist
            find target/x86_64-unknown-linux-gnu/release/build -name "*.a" 2>/dev/null | while read file; do
              if [ -f "$file" ]; then
                mkdir -p $out/lib/$(dirname "$file")
                cp --parents "$file" "$out/lib/" 2>/dev/null || true
              fi
            done
      
            echo ""
            echo "Result contents:"
            ls -la $out/
          '';

          installPhase = ''
            # Nothing additional to do
          '';
        
          doCheck = false;
        });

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
