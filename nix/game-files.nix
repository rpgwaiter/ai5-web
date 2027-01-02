# YU-NO game files package: the non-voice runtime set built by
# tools/package-game-files.sh from Games/YUNO + Games/YUNO-pc98/hoot — both
# variant archives (BG/MES/DATA.ARC + zBG/zMES/zDATA.ARC), SFX/, FLAG00,
# msgothic.ttc, and the M86 music modules + kit.bin. The NixOS module
# (nix/module.nix) serves $out/game and $out/hoot read-only from the store,
# so a deploy needs no hand-placed data directory.
#
# The zip itself is never committed (copyrighted game assets). It is pinned
# here as a fixed-output fetch — only the hash is committed, exactly like
# vgm-files.nix does for the VGM rips. The packaging script is byte-
# deterministic (fixed mtimes/modes, sorted order), so identical contents
# give identical bytes and the hash stays good across re-packages.
#
# To refresh after changing the game files:
#   1. tools/package-game-files.sh            (writes dist/yuno-game-files.zip)
#   2. upload dist/yuno-game-files.zip to `url`
#   3. nix hash file dist/yuno-game-files.zip  ->  update `hash` below
{ pkgs, url ? "https://files.based.radio/Mine/yuno-game-files.zip" }:

let
  hash = "sha256-SbvS4p374gpV614LKjF8/+50OkW45+mYli4X7hlwkC8=";
in
pkgs.runCommand "yuno-game-files" {
  src = pkgs.fetchurl { inherit url hash; };
  nativeBuildInputs = [ pkgs.unzip pkgs.coreutils ];
} ''
  unzip -q "$src" -d extracted
  # The zip carries a single top-level directory; hoist its contents so $out
  # is exactly { game/, hoot/, README.txt, SHA256SUMS }.
  [ -d extracted/yuno-game-files/game ] || { echo "error: no yuno-game-files/game/ in the zip"; exit 1; }
  [ -d extracted/yuno-game-files/hoot ] || { echo "error: no yuno-game-files/hoot/ in the zip"; exit 1; }
  # The zip's own manifest covers every payload file.
  ( cd extracted/yuno-game-files && sha256sum -c SHA256SUMS --quiet ) \
    || { echo "error: SHA256SUMS mismatch — zip does not match its manifest"; exit 1; }
  mkdir -p $out
  cp -r extracted/yuno-game-files/. $out/
''
