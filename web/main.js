// Bootstrap: load the wasm-bindgen module built into ./pkg by wasm-pack.
import init, { engine_version } from "./pkg/yuno_web.js";

const status = document.getElementById("status");

try {
  await init();
  status.textContent = `Engine ${engine_version()} loaded.`;
} catch (err) {
  status.textContent = `Failed to load engine: ${err}`;
  console.error(err);
}
