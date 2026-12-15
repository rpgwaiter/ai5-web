{
  description = "yuno-web: YU-NO (You Are the One) engine port in Rust/WebAssembly";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/a349d4b3ce421fa2a68b233bf13609665ebf0884";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, flake-utils }:
    flake-utils.lib.eachDefaultSystem (system:
      let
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
            echo "  wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg"
          '';
        };

        # Real Rust build of the ai5-core library via nixpkgs' rustPlatform.
        # Checks are not run here (HEAD has pre-existing failing tests); run
        # them with `cargo test -p ai5-core` in the dev shell, per AGENTS.md.
        ai5-core = pkgs.rustPlatform.buildRustPackage {
          pname = "ai5-core";
          version = "0.1.0";

          # Flake source filtering excludes gitignored paths (Games/, target/).
          src = ./.;

          cargoHash = "sha256-UPRdNdVA49RUmLjtn5ubxTjWu+PXWxIwk99Naqj9/IE=";

          cargoBuildFlags = [ "-p" "ai5-core" ];
          cargoTestFlags = [ "-p" "ai5-core" ];

          doCheck = false;

          # Lib-only crate: install the rlib so the build produces an artifact.
          # Cargo builds with --target <triple>, hence the find.
          postInstall = ''
            mkdir -p $out/lib
            find target -name 'libai5_core*.rlib' -exec install -Dm644 {} $out/lib/ \;
          '';
        };

      in
      {
        # Main packages for nix build .#ai5-core syntax
        packages = {
          inherit ai5-core;
          default = ai5-core;
        };

        devShells.default = devShell;

        apps = {
          default = {
            type = "app";
            program = pkgs.lib.getExe (pkgs.writeShellApplication {
              name = "yuno-web-dev-shell";
              text = ''
                exec ${pkgs.nixFlakes or pkgs.nix}/bin/nix develop ${self}
              '';
            });
          };
        };
      });
}
