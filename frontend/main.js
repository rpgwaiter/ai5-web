// YU-NO Web Renderer - Loads Rust engine from wasm and draws output to canvas
// Port of ai5-sdl2 engine for browser

async function loadWasm() {
  const bytes = await fetch('../wasm/pkg/yuno_web_bg.wasm').then(r => r.arrayBuffer());
  const { instance } = await WebAssembly.instantiate(bytes);
  
  return instance;
}

// Create canvas for 320x240 game screen
function createCanvas() {
  const canvas = document.createElement('canvas');
  canvas.width = 320;
  canvas.height = 240;
  canvas.id = 'game-canvas';
  
  const ctx = canvas.getContext('2d', { 
    alpha: false,
    desynchronized: true
  });
  
  return { canvas, ctx };
}

// Draw raw pixel buffer to canvas (RGBA from Rust)
function drawBuffer(buffer) {
  if (!buffer || buffer.length === 0) {
    const canvas = document.getElementById('game-canvas');
    const ctx = canvas.getContext('2d');
    
    // Fill black
    ctx.fillStyle = '#000';
    ctx.fillRect(0, 0, 320, 240);
    return;
  }
  
  const canvas = document.getElementById('game-canvas');
  if (!canvas) return;
  
  const ctx = canvas.getContext('2d');
  
  // Allocate RGBA buffer for canvas (Rust gives us BGRA u32 pixels)
  const data = new Uint8ClampedArray(320 * 240 * 4);
  
  // Convert BGRA to RGBA: swap R and B channels
  for (let i = 0; i < buffer.length && i < 320 * 240; i++) {
    const bgra = buffer[i] >>> 0; // unsigned conversion
    data[i*4 + 0] = (bgra >> 16) & 0xFF;     // R <- old B  
    data[i*4 + 1] = (bgra >> 8) & 0xFF;      // G unchanged
    data[i*4 + 2] = bgra & 0xFF;             // B <- old R
    data[i*4 + 3] = (bgra >> 24) & 0xFF;     // A (should be FF for opaque)
  }
  
  ctx.putImageData({
    imageBitwiseOps: null,
    data: data,
    height: 240,
    width: 320,
    getImageData: function() { return this; },
    createImageBitmap: function() { return this; }
  }, 0, 0);
}

// Status element
const status = document.getElementById('status');

// Main initialization
async function init() {
  try {
    console.log('Loading YU-NO wasm engine...');
    
    // Load the WASM instance
    const instance = await loadWasm();
    
    // Create canvas
    const { canvas } = createCanvas();
    document.body.appendChild(canvas);
    
    status.textContent = 'YU-NO Engine loaded. Canvas ready.';
    console.log('Game canvas: 320x240');
    console.log('WASM instance:', instance);
    
    // The engine exports functions like:
    // - run_script(mes_path) -> Uint8Array (BGRA pixels as u32)
    // - get_framebuffer_size() -> usize
    
    // Try to call the WASM function to execute the title screen script
    try {
      console.log('Calling run_script("mes://START.MES")...');
      const framebuffer = instance.exports.run_script("mes://START.MES");
      
      console.log('Script executed successfully!');
      console.log('Framebuffer type:', ArrayBuffer.isView(framebuffer) ? 'ArrayBuffer' : typeof framebuffer);
      
      // If we got back a Uint8Array (Vec<u8>), draw it
      if (framebuffer instanceof Uint8Array) {
        console.log('Drawing framebuffer with', framebuffer.length, 'bytes');
        drawBuffer(framebuffer);
        status.textContent = 'Title screen rendered!';
      } else {
        // If it's a different type, log for debugging
        console.warn('Unexpected return type:', typeof framebuffer);
      }
      
    } catch (err) {
      console.error('Script execution error:', err);
      status.textContent = 'Error: Script execution failed - ' + err.message;
    }
    
  } catch (err) {
    console.error('Init error:', err);
    status.textContent = 'Error: ' + err.message;
  }
}

// Initialize when DOM is ready
document.addEventListener('DOMContentLoaded', init);
