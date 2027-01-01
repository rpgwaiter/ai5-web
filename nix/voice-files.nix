# YU-NO voice files package: the fan-pack voice overlay (VOICE_A/B/C,
# docs/voice-lines.md) built by tools/package-voice-files.sh from Games/YUNO
# — ~31k .ogg clips (~700 MB) the game scripts request for the optional
# voice overlay. The NixOS module (nix/module.nix) serves it via VOICE_DIR
# (default), so a deploy needs no hand-placed voice directory.
#
# The zip itself is never committed (game assets); it is pinned here as a
# fixed-output fetch — only the hash is committed, exactly like game-files.nix
# does for the runtime set. The packaging script is byte-deterministic
# (fixed mtimes/modes, sorted order), so identical contents give identical
# bytes and the hash stays good across re-packages.
#
# To refresh after changing the voice packs:
#   1. tools/package-voice-files.sh           (writes dist/yuno-voice-files.zip)
#   2. upload dist/yuno-voice-files.zip to `url`
#   3. nix hash file dist/yuno-voice-files.zip  ->  update `hash` below
{ pkgs, url ? "https://files.based.radio/Mine/yuno-voice-files.zip" }:

let
  hash = "sha256-zRBhXMBXaqEH4Yaz+huUSsLPKlNNoAEDtOch0muHW2U=";
in
pkgs.runCommand "yuno-voice-files" {
  src = pkgs.fetchurl { inherit url hash; };
  nativeBuildInputs = [ pkgs.unzip pkgs.coreutils ];
} ''
  unzip -q "$src" -d extracted
  # The zip carries a single top-level directory; hoist its contents so $out
  # is exactly { VOICE_A/, VOICE_B/, VOICE_C/, README.txt, SHA256SUMS }.
  for d in VOICE_A VOICE_B VOICE_C; do
    [ -d "extracted/yuno-voice-files/$d" ] || { echo "error: no yuno-voice-files/$d/ in the zip"; exit 1; }
  done
  # The zip's own manifest covers every payload file.
  ( cd extracted/yuno-voice-files && sha256sum -c SHA256SUMS --quiet ) \
    || { echo "error: SHA256SUMS mismatch — zip does not match its manifest"; exit 1; }
  mkdir -p $out
  cp -r extracted/yuno-voice-files/. $out/
''
