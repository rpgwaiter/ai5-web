{
  description = "yuno-web: YU-NO (elf Classics) engine port in Rust/WebAssembly";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = {
    self,
    nixpkgs,
    flake-utils,
    rust-overlay,
  }:
    flake-utils.lib.eachDefaultSystem (system: let
      pkgs = import nixpkgs {
        inherit system;
        overlays = [(import rust-overlay)];
      };

      rustToolchain = pkgs.rust-bin.stable.latest.default.override {
        extensions = ["rust-src" "clippy" "rustfmt"];
        targets = ["wasm32-unknown-unknown"];
      };

      # Shared dev shell environment
      devShell = pkgs.mkShell {
        packages = [
          rustToolchain
          pkgs.wasm-pack
          pkgs.wasm-bindgen-cli
          pkgs.binaryen
          pkgs.pkg-config
          pkgs.python3
          pkgs.clang
          pkgs.glibc
          pkgs.nodejs
        ];

        shellHook = ''
          echo "yuno-web dev shell: $(rustc --version)"
        '';
      };
    in {
      packages.default = pkgs.rustPlatform.buildRustPackage {
        pname = "ai5-core";
        version = "0.1.0";
        src = ./.;
        cargoLock.lockFile = ./Cargo.lock;
        cargoBuildFlags = ["-p" "ai5-core"];
        doCheck = false;
      };

      # WASM build of the engine for hosting (used by nix/module.nix):
      # the same wasm-pack command as AGENTS.md. buildRustPackage is only
      # there for the cargo registry; the native build/check/install steps
      # are replaced, and wasm-pack writes the web-target output to $out.
      packages.wasm = import ./nix/wasm.nix {inherit pkgs rustToolchain;};
      # packages.wasm = pkgs.rustPlatform.buildRustPackage {
      #   pname = "yuno-web-wasm";
      #   version = "0.1.0";
      #   src = ./.;
      #   cargoLock.lockFile = ./Cargo.lock;
      #   doCheck = false;
      #   nativeBuildInputs = [ pkgs.wasm-pack pkgs.wasm-bindgen-cli pkgs.binaryen ];
      #   buildPhase = ''
      #     runHook preBuild
      #     # Nix builds run with HOME=/homeless-shelter (read-only); give
      #     # wasm-pack/cargo a writable cache location.
      #     export HOME="''${TMPDIR:-/tmp}/home"
      #     mkdir -p "$HOME"
      #     # buildRustPackage's overlay rustc wants an external lld for
      #     # wasm32 linking; the flake toolchain (same as the dev shell,
      #     # where this build works) links internally. Force it via RUSTC.
      #     export RUSTC="${rustToolchain}/bin/rustc"
      #     wasm-pack build crates/yuno-web --target web --out-dir $out
      #     runHook postBuild
      #   '';
      #   installPhase = ''
      #     runHook preInstall
      #     runHook postInstall
      #   '';
      # };

      # Frontend bundle for hosting: the source plus its npm deps in $out,
      # so `node $out/server.js` runs standalone (no checkout needed).
      packages.web = import ./nix/frontend.nix {inherit pkgs;};

      # The PC-98 game's music as VGM rips (the VGMRips pack, pinned
      # track-by-track in nix/vgm-files.nix — the archive.org item behind
      # it holds disk images, not VGMs). Gunzipped .vgm files for the
      # OPNA/VGM-player work. The 89 tracks stay per-track fixed-output
      # fetches rather than flake inputs; only the hashes are committed.
      packages.vgm = import ./nix/vgm-files.nix {inherit pkgs;};

      # Extracted game files for hosting: the non-voice runtime set built by
      # tools/package-game-files.sh, pinned from a URL by hash in
      # nix/game-files.nix (only the hash is committed, never the zip).
      # The NixOS module serves $out/game and $out/hoot from the store.
      packages.gameFiles = import ./nix/game-files.nix {inherit pkgs;};

      # The fan-pack voice overlay (VOICE_A/B/C), same pinned-zip treatment
      # (tools/package-voice-files.sh -> nix/voice-files.nix). The NixOS
      # module serves it via VOICE_DIR.
      packages.voiceFiles = import ./nix/voice-files.nix {inherit pkgs;};

      devShells.default = devShell;

      apps.dev-server = {
        type = "app";
        program = toString (pkgs.writeShellScript "yuno-dev-server" ''
          export PATH="${pkgs.nodejs}/bin:${pkgs.git}/bin:$PATH"
          cd "$(git rev-parse --show-toplevel)/frontend" && exec npm start
        '');
      };

      apps.test-setup = import ./nix/test-setup.nix {inherit pkgs;};
    })
    // {
      # NixOS module for running the game as a service, at the conventional
      # top level (inputs.self.nixosModules.default). Curried with self so
      # the package/wasmDir defaults resolve the consuming system's packages.
      nixosModules.default = import ./nix/module.nix {inherit self;};
    };
}
