import express from 'express';
import { fileURLToPath } from 'url';
import { dirname, join } from 'path';

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);

const app = express();
const PORT = 8081;

// Serve frontend static files
app.use(express.static(__dirname));

// Serve WASM files from ../wasm/pkg
app.use('/wasm', express.static(join(__dirname, '..', 'wasm', 'pkg')));

// CORS headers for WASM
app.use((req, res, next) => {
  res.header('Access-Control-Allow-Origin', '*');
  res.header('Cross-Origin-Embedder-Policy', 'require-corp');
  res.header('Cross-Origin-Opener-Policy', 'same-origin');
  next();
});

app.listen(PORT, () => {
  console.log(`YU-NO Web Engine server running at http://localhost:${PORT}/`);
  console.log(`Frontend: http://localhost:${PORT}/index.html`);
  console.log(`WASM: http://localhost:${PORT}/wasm/yuno_web_bg.wasm`);
  console.log('Press Ctrl+C to stop');
});
