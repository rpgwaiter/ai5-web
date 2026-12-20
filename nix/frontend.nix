{ pkgs }:
pkgs.buildNpmPackage {
  pname = "yuno-web-frontend";
  version = "0.1.0";
  src = ../frontend;
  npmDepsHash = "sha256-fanPgCJVtvDHhQAowr5y2CfD1y8aMWe9QUcg4iejz/U=";
  dontNpmBuild = true; # plain JS served as-is; `npm start` is the only script
  # Flatten buildNpmPackage's npm-prefix layout ($out/lib/node_modules/
  # <pname>/) into the classic app layout ($out/server.js +
  # $out/node_modules), so the NixOS service doesn't have to know it.
  postInstall = ''
    cp -R "$out/lib/node_modules/yuno-web-frontend/." "$out/"
    rm -rf "$out/lib"
  '';
}
