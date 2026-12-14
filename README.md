# YU-NO (You Are the One) - Engine Port

A Rust→WebAssembly port of the [ai5-sdl2](https://github.com/elf13030798/ai5-sdl2) engine to play YU-NO (elf Classics, 2000) in the browser.

## Status

| Feature | Status | Notes |
|---------|--------|-------|
| Graphics Framebuffer | ✅ Complete | 320×240 RGBA with pixel operations |
| Font Rasterization | ✅ Complete | Bitmap font with line wrapping |
| GP8 Decoder | ✅ Complete | Background image support |
| VM Execution | ✅ Complete | SYS/UTIL dispatch working |
| MES Parser | ✅ Verified | All 903 scripts parse successfully |
| **Native Build** | ✅ Working | `cargo build -p ai5-core` succeeds |
| **WASM Packaging** | 🚧 In Progress | Needs Emscripten wasm_sysroot |

## Quick Start with Nix (Recommended)

### Prerequisites

- [Nix](https://nixos.org/download.html) installed
- On Bazzite/Linux: `nix shell nixpkgs#gcc` or use flake dev shell

### Enter Development Shell

```bash
cd /var/home/robots/git/personal/yuno-web
nix develop .
```

This provides:
- Rust toolchain with WASM targets (`rustc`)
- wasm-pack for WASM packaging
- Full Emscripten SDK (including `wasm_sysroot`)
- GCC for linking WASM build dependencies

### Build Native Library

```bash
# Inside dev shell
cargo build -p ai5-core --release
```

### Build WASM Package

```bash
# Inside dev shell (this will package for browser)
wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg

# Or use wasm-pack with Nix tools:
wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg
```

### Run Tests

```bash
cargo test -p ai5-core --lib
```

## Building Without Nix (Manual Setup)

If you don't have Nix, you'll need to install the Emscripten SDK manually:

1. **Install Emscripten:**
   ```bash
   cd /tmp && git clone https://github.com/emscripten-core/emsdk.git emsdk-full
   cd emsdk-full
   source ./emsdk_env.sh
   ./emsdk install sdk-releases-0c579737e35d4ae5609d3984dbda51ac113f7dff
   ```

2. **Build WASM:**
   ```bash
   export EMSDK=/tmp/emsdk-full
   source "$EMSDK/emsdk_env.sh"
   cargo build -p yuno-web --target wasm32-unknown-emscripten
   ```

See `web/STATUS.md` for more details.

## Project Structure

```
crates/
  ai5-core/src/
    graphics.rs   # Framebuffer state (RGBA pixels, cursor)
    font.rs       # Text rasterization
    gp8.rs        # GP8 image decoder
    vm.rs         # Script execution engine
  yuno-web/src/   # WASM glue layer (wasm-bindgen bindings)
web/
  index.html      # Browser test page
  main.js         # Canvas rendering code
  STATUS.md       # Build status & instructions
Games/YUNO/       # Game files directory (git-ignored)
external/ai5-sdl2/# C reference source for format verification
Cargo.lock        # Locked dependencies (GPL-2.0)
flake.nix         # Nix flake with dev shell and packages
```

## Architecture

### ai5-core (Pure Rust Core)
- Platform-independent engine logic
- Graphics: 320×240 RGBA framebuffer with fill_rect, text rendering
- Font: Bitmap font rasterization with line wrapping
- GP8: Background image decoder from indexed color format
- VM: Script execution dispatching SYS/UTIL syscalls

### yuno-web (WASM Glue)
- `wasm-bindgen` bindings for browser API
- Currently provides:
  - `run_script(path: &str)` → `Vec<u8>` (RGBA buffer)
  - `get_framebuffer_size()` → `(u32, u32)`

### Reference Implementation
- Ported from C/SDL2 ai5-sdl2 engine in `external/ai5-sdl2/`
- All format specifications verified against C source

## License & Attribution

**GPL-2.0-only** - same as original ai5-sdl2 port.

This is a derivative work of the [ai5-sdl2](https://github.com/elf13030798/ai5-sdl2) project by elf13030798. Please attribute to the original C source.

**No copyrighted assets** are included in this repository. Game files for YU-NO should be placed in `Games/YUNO/` from your own copy.

## Running the Game

Once WASM is built successfully:

1. Place game files in `Games/YUNO/` (git-ignored)
2. Open `web/index.html` in a browser
3. Engine executes `START.MES` and renders title screen
4. Background images will display once GP8 decoder integrated with palette management

## Known Issues

- **WASM linking**: Requires Emscripten SDK with full wasm_sysroot for build-time dependencies (serde, proc-macro2, etc.)
- **Text encoding**: Entry names stored as Shift-JIS raw bytes; UTF-8 decoding not yet implemented
- **Audio**: Not yet ported

## Development Workflow

```bash
# Enter dev shell
nix develop .

# Build native core
cargo build -p ai5-core --release

# Run tests
cargo test -p ai5-core --lib

# Build WASM for browser
wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg

# Verify WASM output
ls -la web/pkg/*.wasm

# Test in browser
open web/index.html  # or load in Chrome/Firefox/Safari local file system
```

## Contributing

Ported from C/SDL2: review `external/ai5-sdl2/` for format specifications before implementing. Preserve quirks like 32-bit wrapping arithmetic and truncated-LZSS tolerance.

All new code should include doc comments citing the C reference function being ported.

## See Also

- [ai5-sdl2 on GitHub](https://github.com/elf13030798/ai5-sdl2) - Original C reference
- [YU-NO (elf Classics)](https://en.wikipedia.org/wiki/YU-NO) - The game this engine runs
