{ pkgs, rustToolchain }:
pkgs.rustPlatform.buildRustPackage {
  pname = "yuno-web-wasm";
  version = "0.1.0";
  src = ../.;
  cargoLock.lockFile = ../Cargo.lock;
  doCheck = false;
  nativeBuildInputs = [pkgs.wasm-pack pkgs.wasm-bindgen-cli pkgs.binaryen];
  buildPhase = ''
    runHook preBuild
    # Nix builds run with HOME=/homeless-shelter (read-only); give
    # wasm-pack/cargo a writable cache location.
    export HOME="''${TMPDIR:-/tmp}/home"
    mkdir -p "$HOME"
    # buildRustPackage's overlay rustc wants an external lld for
    # wasm32 linking; the flake toolchain (same as the dev shell,
    # where this build works) links internally. Force it via RUSTC.
    export RUSTC="${rustToolchain}/bin/rustc"
    wasm-pack build crates/yuno-web --target web --out-dir $out
    runHook postBuild
  '';
  installPhase = ''
    runHook preInstall
    runHook postInstall
  '';
}
