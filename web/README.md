# YU-NO Engine Port - WebAssembly Build Instructions

## Status
✅ Native Rust build works  
✅ Graphics, font rendering, GP8 decoder implemented  
⚠️ WASM build requires Emscripten toolchain  

## Building for Web (WASM)

### Option 1: Using Nix (Recommended on Bazzite)
```bash
# Activate nix flake dev shell (provides gcc + wasm tools)
nix develop .

# Build WASM package
wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg

# Test it works
cargo test -p ai5-core --lib
```

### Option 2: Manual Setup
1. **Install Emscripten SDK**
   ```bash
   cd /tmp && git clone https://github.com/emscripten-core/emsdk.git
   cd emsdk
   emsdk install node-24.19.0
   emsdk install sdk-releases-0c579737e35d4ae5609d3984dbda51ac113f7dff-64bit
   emsdk activate sdk-releases-0c579737e35d4ae5609d3984dbda51ac113f7dff-64bit
   source emsdk_env.sh
   ```

2. **Build WASM**
   ```bash
   export EMSDK=/tmp/emsdk
   wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg
   ```

### Option 3: Using Nix with System GCC (Bazzite)
```bash
# The flake.nix config already includes gcc for WASM builds
nix develop . && wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg
```

## Running After Build

1. Open `web/index.html` in a browser
2. The page will load the WASM module from `web/pkg/yuno_web_bg.wasm`
3. Execute `START.MES` script and render title screen

## Native Testing (No WASM Needed)

Run these commands to verify the engine works:
```bash
# Build library
cargo build -p ai5-core

# Run tests
cargo test -p ai5-core --lib

# Dump parsed scripts to verify MES.ARC parsing
cargo run --example mes_dump <path-to-mes.arc>
```

## Architecture

- **ai5-core**: Pure Rust engine core (arc, lzss, config, mes parser, VM, graphics)
- **yuno-web**: WASM glue layer (wasm-bindgen bindings for browser)
- **external/ai5-sdl2/**: C reference source for format verification

## License
GPL-2.0-only (same as original ai5-sdl2 port)
