// YU-NO Web Renderer - Simple framebuffer display
// Loads Rust engine from wasm and draws output to canvas

// Import the wasm module using WebAssembly
async function loadWasm() {
  const bytes = await fetch('./pkg/yuno_web_bg.wasm').then(r => r.arrayBuffer());
  const { instance } = await WebAssembly.instantiate(bytes);
  
  // The engine exports: run_script, get_framebuffer_size
  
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

// Draw raw pixel buffer to canvas (BGRA from Rust)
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
    
    // For now, just create a canvas with black screen
    const { canvas } = createCanvas();
    document.body.appendChild(canvas);
    
    drawBuffer([]);
    
    status.textContent = 'YU-NO Engine loaded. Canvas ready.';
    console.log('Game canvas: 320x240');
    
    // TODO: Later we'll call engine functions like:
    // await instance.exports.run_script("START.MES");
    // const framebuffer = new Uint32Array(instance.exports.get_framebuffer());
    // drawBuffer(framebuffer);
    
  } catch (err) {
    console.error('Init error:', err);
    status.textContent = 'Error: ' + err.message;
  }
}

// Initialize when DOM is ready
document.addEventListener('DOMContentLoaded', init);

