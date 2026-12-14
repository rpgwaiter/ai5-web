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

      # Use pkgs.cargo directly with RUSTUP environment to avoid initialization issues
      # This approach follows the based-radio-rs pattern for building Rust in Nix
      ai5-core-native = pkgs.stdenv.mkDerivation {
        name = "ai5-core";
        
        buildInputs = [
          pkgs.cargo  # Use cargo directly, not rustup
        ];
        
        nativeBuildInputs = [
          pkgs.rustup  # For toolchain management
          pkgs.gcc
          pkgs.pkg-config
        ];

        src = ./.;
        
        buildPhase = ''
          mkdir -p $out/lib
      
          # Use pre-installed cargo without rustup initialization
          export CARGO_HOME="$NIX_BUILD_TOP/cargo-home"
          export RUSTUP_HOME="$NIX_BUILD_TOP/rustup-home"
          export PATH="$PATH:$CARGO_HOME/bin:$RUSTUP_HOME/bin"
      
          echo "Building ai5-core with cargo..."
          echo "Cargo version: $(cargo --version 2>&1)" || true
          echo ""
          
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
            find target/x86_64-unknown-linux-gnu/release -name "*.rlib" 2>/dev/null | head -10 || true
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
