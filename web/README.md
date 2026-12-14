# YU-NO Engine - Web Assembly Package

## Current Status

✅ **Native Rust Build** - Fully working with all features implemented  
✅ **Graphics Module** - 320×240 RGBA framebuffer with text rendering  
✅ **Font Rasterization** - Bitmap font support with line wrapping  
✅ **GP8 Decoder** - Background image loading ready  
⚠️ **WASM Packaging** - Requires proper WASM toolchain (lld, libcxx)  

## Quick Build Commands

### Using Nix Development Shell (Recommended)

```bash
cd /var/home/robots/git/personal/yuno-web

# Enter dev shell (provides rustc, wasm-pack, gcc, lld)
nix develop .

# Build WASM package
wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg

# Verify output
ls -la web/pkg/*.wasm
```

### Manual Emscripten Setup

If Nix is not available, install Emscripten SDK first:

```bash
cd /tmp && git clone https://github.com/emscripten-core/emsdk.git emsdk-full
cd emsdk-full
source ./emsdk_env.sh
./emsdk activate sdk-releases-0c579737e35d4ae5609d3984dbda51ac113f7dff
```

Then build WASM:

```bash
export EMSDK=/tmp/emsdk-full
source "$EMSDK/emsdk_env.sh"
cargo build -p yuno-web --target wasm32-unknown-emscripten
# Copy to web/pkg if needed
cp target/wasm32-unknown-emscripten/release/*.wasm ../../web/pkg/
```

## Testing the Build

Once WASM is built successfully:

```bash
# Open in browser
open web/index.html  # macOS
xdg-open web/index.html  # Linux
start web/index.html  # Windows
```

The page will:
1. Load the WASM module from `web/pkg/yuno_web_bg.wasm`
2. Execute the title screen script (`START.MES`)
3. Render text output on the canvas

## File Structure

After successful WASM build, you'll have in `web/pkg/`:

```
yuno_web.js       # JavaScript glue code (wasm-bindgen)
yuno_bg.wasm      # WebAssembly binary (~250KB+)
package.json      # Package metadata
```

## Architecture

### Native Rust Core (`ai5-core`)
- Pure Rust engine with no platform dependencies
- Graphics: Framebuffer state management (RGBA pixels)
- Font: Bitmap font rasterizer with line wrapping
- GP8: Background image decoder from indexed color format
- VM: Script execution engine dispatching SYS/UTIL syscalls

### WASM Glue Layer (`yuno-web`)
- `wasm-bindgen` bindings for browser API
- Exports:
  - `run_script(script_path: &str) -> Vec<u8>` (RGBA buffer)
  - `get_framebuffer_size() -> (u32, u32)`

## Running After Build

1. Place game files in `Games/YUNO/` directory
2. Open `web/index.html` in a modern browser (Chrome/Firefox/Safari)
3. WASM module loads automatically from `web/pkg/`
4. Engine executes `START.MES` and renders title screen

## Building for Deployment

For production deployment:

```bash
wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg --release
```

Then copy to your web server:
- `web/pkg/yuno_web_bg.wasm`
- `web/pkg/yuno_web.js`
- `web/index.html`

## Native Testing (No WASM)

To test engine functionality without WASM:

```bash
# Build native library
cargo build -p ai5-core --release

# Run unit tests
cargo test -p ai5-core --lib

# Dump parsed scripts to verify MES.ARC parsing
cargo run --example arc_dump Games/YUNO/MES.ARC
```

## License

GPL-2.0-only (same as original ai5-sdl2 port)

This is a derivative work of the YU-NO engine from ai5-sdl2. Please attribute to the original C source in external/ai5-sdl2/.

## See Also

- Main project: `/README.md`
- Build status: `web/STATUS.md`
- [ai5-sdl2 on GitHub](https://github.com/elf13030798/ai5-sdl2)
