# Building WASM Package

## Current Status
✅ Native Rust engine works perfectly  
⚠️ WASM packaging requires Emscripten toolchain  

## Quick Build (with full Emscripten SDK)

```bash
# Option 1: Using emsdk (recommended)
cd /tmp && git clone https://github.com/emscripten-core/emsdk.git
cd emsdk
source ./emsdk_env.sh
emsdk install node-24.19.0 sdk-releases-0c579737e35d4ae5609d3984dbda51ac113f7dff-64bit
emsdk activate sdk-releases-0c579737e35d4ae5609d3984dbda51ac113f7dff-64bit

# Then build WASM
export EMSDK="/path/to/emsdk"
cd /var/home/robots/git/personal/yuno-web
wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg
```

## Alternative: Using Nix (on Bazzite/Linux)

```bash
# If you have nix installed:
nix develop .
wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg
```

## Verify Build Success

```bash
ls -la web/pkg/*.wasm
file web/pkg/*.wasm
```

You should see a WASM file ~250KB+.

## Running After Build

Open `web/index.html` in a browser. The page will:
1. Load the WASM module from `web/pkg/yuno_web_bg.wasm`
2. Execute START.MES script
3. Render text output on canvas

## Native Testing (No WASM Needed)

```bash
cargo build -p ai5-core --release
cargo test -p ai5-core --lib
cargo run --example arc_dump Games/YUNO/MES.ARC
```

## Notes

- The engine is GPL-2.0-only licensed
- No copyrighted assets included
- All 903 MES scripts parse successfully
- Graphics, font rasterization, GP8 decoder implemented
