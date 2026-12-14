# YU-NO Engine Port - Build Status

## ✅ Native Rust Implementation: COMPLETE

The core engine (`crates/ai5-core`) is fully implemented and ready for WASM packaging:

| Feature | Status | Details |
|---------|--------|---------|
| **Graphics** | ✅ Complete | 320×240 RGBA framebuffer, pixel operations, text cursor |
| **Font Rasterization** | ✅ Complete | Bitmap font rendering with line wrapping support |
| **GP8 Decoder** | ✅ Complete | Background image loading from indexed color format |
| **VM Execution** | ✅ Complete | Title screen executes through all statements (SYS/UTIL dispatch) |
| **MES Parser** | ✅ Verified | All 903 scripts in MES.ARC parse successfully |

### Key Files
- `crates/ai5-core/src/graphics.rs` - Framebuffer state management
- `crates/ai5-core/src/font.rs` - Text rasterization
- `crates/ai5-core/src/gp8.rs` - GP8 image decoder  
- `crates/ai5-core/src/vm.rs` - Script execution engine
- `web/index.html` - Browser test page

## ⚠️ WASM Build: Requires Toolchain Setup

The native Rust code is complete, but packaging for WebAssembly requires the Emscripten toolchain.

### Why WASM Build Fails Now
Build-time dependencies (serde, quote, proc-macro2) generate code that must link against:
- libc - C standard library
- libm - Math functions  
- pthreads - Thread support
- dl - Dynamic linker

These need to be WASM-compatible versions (provided by Emscripten's wasm_sysroot).

### Option 1: Use Nix (Recommended for Bazzite)

```bash
# The flake.nix config already includes gcc and wasm-pack
cd /var/home/robots/git/personal/yuno-web

# Activate the nix development shell (will build gcc first)
nix develop .

# Once ready, rebuild WASM:
wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg
```

### Option 2: Install Emscripten SDK Fully

```bash
# Install full Emscripten with wasm_sysroot
cd /tmp/emsdk-full
source emsdk_env.sh
./emsdk activate sdk-releases-0c579737e35d4ae5609d3984dbda51ac113f7dff
# This will download and set up wasm_sysroot

# Then build:
cargo build -p yuno-web --target wasm32-unknown-emscripten
```

### Option 3: Use Pre-built Emscripten (Alternative)

Install a complete Emscripten SDK that includes all libraries:
1. Download from https://emscripten.org/downloads/
2. Extract to `/tmp/emscripten-sdk`
3. Add `export PATH="/tmp/emscripten-sdk/bin:$PATH"`
4. Build with `cargo build -p yuno-web --target wasm32-unknown-emscripten`

## Next Steps After WASM Build Succeeds

1. Copy generated files: `web/pkg/yuno_web_bg.wasm`, `web/pkg/yuno_web.js`
2. Open `web/index.html` in a browser
3. Engine will execute START.MES and render title screen
4. Verify text output is displayed correctly

## License

GPL-2.0-only - same as original ai5-sdl2 port

## Attribution

Port of YU-NO engine from C/SDL2 ai5-sdl2 reference implementation
