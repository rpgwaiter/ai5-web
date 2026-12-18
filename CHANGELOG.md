# Changelog

All notable changes to this project are documented here. Versioning follows
semver; `Cargo.toml` (workspace) and `frontend/package.json` carry the same
version and are bumped together.

## 0.1.0 — first playable port

- Run YU-NO (elf Classics) and the TLWiki English build in the browser via wasm.
- Custom game cursors, functional keyboard/mouse input, skip-able cutscenes.
- Audio: BGM/SE played through Web Audio from the game's music archive.
- Save management: browser-saved FLAG files overlay the shipped save data;
  panel to list, download, import, delete and clear.
- Save states: whole-VM snapshots for debugging, stored in IndexedDB.
- Fonts: English text renders from `msgothic.ttc` face 1 (MS PGothic) with
  the C engine's `char_size_p` advances and a mono blit threshold.
- Dev tooling: collapsable panels, zoom and fullscreen game view.