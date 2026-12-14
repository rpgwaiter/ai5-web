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

      # Build ai5-core Rust library using crane (cargo + nix)
      # Crane is a modern cargo-based build system for Nix that works with flake-utils
      craneLib = pkgs.buildRust {
        pname = "ai5-core";
        version = "0.1.0";
        
        src = ./.;
        
        cargoLock.lockFile = ./Cargo.lock;
      
        nativeBuildInputs = [
          pkgs.pkg-config
          pkgs.gcc
        ];

        meta = {
          description = "YU-NO engine core library (Rust)";
          license = pkgs.lib.licenses.gpl2Only;
        };
      };

    in
    {
      # Main packages for nix build .#ai5-core syntax
      packages = {
        ai5-core = craneLib;
        default = craneLib;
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
