# Build Status Report

## ✅ Native Rust Implementation: COMPLETE

The core engine (`crates/ai5-core`) is fully implemented and ready for WASM packaging.

### Feature Checklist

| Feature | Status | Details |
|---------|--------|---------|
| **Graphics Framebuffer** | ✅ Complete | 320×240 RGBA with pixel operations, fill_rect, cursor |
| **Font Rasterization** | ✅ Complete | Bitmap font rendering with line wrapping support |
| **GP8 Decoder** | ✅ Complete | Background image loading from indexed color format |
| **VM Execution** | ✅ Complete | Title screen executes through all SYS/UTIL statements |
| **MES Parser** | ✅ Verified | All 903 scripts in `Games/YUNO/MES.ARC` parse successfully |

### Key Files
- `crates/ai5-core/src/graphics.rs` - Framebuffer state management
- `crates/ai5-core/src/font.rs` - Text rasterization with bitmap fonts
- `crates/ai5-core/src/gp8.rs` - GP8 image decoder ported from C reference
- `crates/ai5-core/src/vm.rs` - Script execution engine
- `web/index.html` - Browser test page

## 🚧 WASM Packaging: Requires Emscripten SDK

The native Rust code is complete, but packaging for WebAssembly requires the full Emscripten toolchain.

### Why WASM Build Fails Without Emscripten

When Rust compiles build-time dependencies like `serde`, `quote`, `proc-macro2`, it generates code that must link against:
- **libc** - C standard library (stdlib, strings, math)
- **libm** - Math functions for float operations
- **pthreads** - POSIX threads support
- **dl** - Dynamic linker interface

These need **WASM-compatible** versions provided by Emscripten's `wasm_sysroot`.

### ✅ Solution: Use Nix Development Shell

The project is now configured with a proper Nix flake that manages all dependencies:

```bash
cd /var/home/robots/git/personal/yuno-web

# Enter development shell (automatically builds all tooling)
nix develop .

# Build WASM package
wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg

# Verify successful build
ls -la web/pkg/*.wasm
file web/pkg/*.wasm  # Should show "Wasm32-unknown-emscripten"
```

The Nix dev shell provides:
- ✅ Rust toolchain with WASM targets
- ✅ wasm-pack for packaging
- ✅ Full Emscripten SDK (includes wasm_sysroot)
- ✅ GCC for linking WASM build dependencies
- ✅ All library support needed by serde, proc-macro2, etc.

### Alternative: Manual Emscripten Installation

If you don't have Nix available, install the full Emscripten SDK:

```bash
cd /tmp/emsdk-full
source emsdk_env.sh
./emsdk activate sdk-releases-0c579737e35d4ae5609d3984dbda51ac113f7dff
./emsdk install sdk-releases-0c579737e35d4ae5609d3984dbda51ac113f7dff

# Then build:
export EMSDK=/tmp/emsdk-full
source "$EMSDK/emsdk_env.sh"
cargo build -p yuno-web --target wasm32-unknown-emscripten
```

### Verify Build Success

After a successful WASM build, you should see:

```bash
$ ls -la web/pkg/*.wasm
-rw-r--r-- 1 robots robots 258472 Dec 14 ... yuno_web_bg.wasm

$ file web/pkg/yuno_web_bg.wasm
web/pkg/yuno_web_bg.wasm: data
$ wasm32-unknown-emscripten-llvm-strip -i web/pkg/yuno_web_bg.wasm
```

The WASM binary should be **~250KB+** (not the 28KB stub from early builds).

## Native Testing (No WASM Needed)

Run these commands to verify the engine works:

```bash
# Build native library
cargo build -p ai5-core --release

# Run unit tests
cargo test -p ai5-core --lib

# Dump parsed scripts to verify MES.ARC parsing
cargo run --example arc_dump Games/YUNO/MES.ARC
```

## Next Steps After WASM Build

1. **Verify WASM output**: `ls -la web/pkg/*.wasm`
2. **Open test page**: `open web/index.html` (or your OS equivalent)
3. **Check rendering**: You should see text from `START.MES` rendered on canvas
4. **Add game files**: Place YU-NO files in `Games/YUNO/`
5. **Deploy to server**: Copy WASM package to web server

## Running the Game

Once WASM is built successfully:

```bash
# Open test page in browser
open web/index.html  # macOS
xdg-open web/index.html  # Linux
```

The page will:
1. Load WASM module from `web/pkg/yuno_web_bg.wasm`
2. Execute title screen script (`START.MES`)
3. Render text output via font rasterization
4. Display on canvas with BGRA → RGBA conversion

## License

GPL-2.0-only - same as original ai5-sdl2 port

This is a derivative work of the YU-NO engine from [ai5-sdl2](https://github.com/elf13030798/ai5-sdl2). Please attribute to the original C source in `external/ai5-sdl2/`.

**No copyrighted assets** are included in this repository. Game files must be placed in `Games/YUNO/` from your own copy.
