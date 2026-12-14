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

      # Build using the workspace with only ai5-core crate targeted
      # Using cached dependencies from Cargo.lock to avoid network issues
      ai5-core-native = pkgs.stdenv.mkDerivation {
        name = "ai5-core";
        
        buildInputs = [
          pkgs.cargo  # Use cargo directly for building
        ];
        
        nativeBuildInputs = [
          pkgs.pkg-config
          pkgs.gcc
        ];

        src = ./.;  # Include full workspace for proper edition resolution
        
        # Use CARGO_REGISTRIES_CRATES_IO_PROTOCOL to use pinned registry (faster in sandbox)
        buildPhase = ''
          mkdir -p $out/lib
      
          echo "Building ai5-core with cargo..."
          echo "Cargo version: $(cargo --version)"
          echo ""
          
          # Use the cached Cargo.lock and avoid fetching from crates.io if possible
          export CARGO_REGISTRIES_CRATES_IO_PROTOCOL="sparse"
          export RUSTFLAGS="-C link-arg=-fuse-ld=lld"  # Use lld linker for better WASM support
          
          # Build only the ai5-core library, using workspace root for proper manifest parsing
          cargo build --release --manifest-path ./Cargo.toml \
            --target x86_64-unknown-linux-gnu \
            -p ai5-core 2>&1 | tee build.log
      
          mkdir -p $out/lib
      
          # Copy the built library
          if [ -f "target/x86_64-unknown-linux-gnu/release/libai5_core.rlib" ]; then
            cp target/x86_64-unknown-linux-gnu/release/libai5_core.rlib $out/lib/
            echo "Copied libai5_core.rlib to $out/lib/"
          else
            echo "Warning: libai5_core.rlib not found, checking alternatives..."
            ls -la target/x86_64-unknown-linux-gnu/release/*.rlib 2>/dev/null || true
          fi
      
          # Copy .so shared library if it exists
          if [ -f "target/x86_64-unknown-linux-gnu/release/libai5_core.so" ]; then
            cp target/x86_64-unknown-linux-gnu/release/libai5_core.so $out/lib/
            echo "Copied libai5_core.so to $out/lib/"
          fi
      
          # Copy .rlib dependencies
          if [ -d "target/x86_64-unknown-linux-gnu/release/deps" ]; then
            mkdir -p $out/lib/deps
            cp target/x86_64-unknown-linux-gnu/release/deps/*.rlib $out/lib/deps/ 2>/dev/null || true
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
