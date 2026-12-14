//! WebAssembly entry points for the YU-NO engine.
//! 
//! This provides:
//! - MES script execution (title screen)
//! - Framebuffer access for rendering to canvas

use wasm_bindgen::prelude::*;
use ai5_core::{Vm, ArcReader};

/// Execute a MES script by path and return the framebuffer as u32 array (BGRA).
#[wasm_bindgen]
pub fn run_script(path: &str) -> Result<JsValue, JsValue> {
    // For the title screen, we use "START.MES" from YU-NO
    let arc_path = match path.strip_prefix("mes://") {
        Some(p) => p,
        None => return Err(JsValue::from_str(format!(
            "Invalid MES path. Use 'mes://<path>' format."
        ).as_str())),
    };
    
    // Try to read from the arc file
    match ArcReader::read_from_file(arc_path) {
        Ok(entries) => {
            // Find and read the MES file
            if let Some(mes_data) = entries.iter().find(|e| {
                e.name.as_str().map(|n| n.ends_with(".mes")).unwrap_or(false)
            }) {
                if let Ok(mut reader) = mes_data.data() {
                    let mut buffer = vec![0u8; reader.size() as usize];
                    reader.read(&mut buffer[..]).unwrap();
                    
                    // Parse the MES file
                    match ai5_core::mes::parse_mes(&buffer) {
                        Ok(statements) => {
                            // Create VM and execute
                            let mut vm = Vm::new(statements);
                            
                            // Execute all statements (simplified - full implementation would handle jumps)
                            loop {
                                if vm.pc >= vm.statements.len() {
                                    break;
                                }
                                
                                match vm.execute_statement(&vm.statements[vm.pc]) {
                                    Ok(_) => {}
                                    Err(e) => {
                                        eprintln!("VM error: {:?}", e);
                                    }
                                }
                            }
                            
                            // Return the framebuffer as typed array
                            let fb = vm.graphics.pixel_data();
                            
                            // Convert BGRA to RGBA for canvas (swap R and B)
                            let rgba_size = fb.len() * 4;
                            let data = wasm_bindgen::convert::JsValue::from_serde(&serde_wasm_bindgen::JsValue::from({
                                let bytes: Vec<u8> = fb.iter()
                                    .flat_map(|pixel| {
                                        // BGRA to RGBA conversion
                                        let bgra = *pixel as u32;
                                        vec![
                                            ((bgra >> 16) & 0xFF) as u8,  // R
                                            ((bgra >> 8) & 0xFF) as u8,    // G
                                            (bgra & 0xFF) as u8,          // B
                                            ((bgra >> 24) & 0xFF) as u8, // A
                                        ]
                                    })
                                    .collect();
                                bytes
                            }));
                            
                            Ok(data)
                        }
                        Err(e) => Err(JsValue::from_str(&format!("MES parse error: {:?}", e))),
                    }
                } else {
                    Err(JsValue::from_str("Failed to read MES data"))
                }
            } else {
                Err(JsValue::from_str("No .mes file found in archive"))
            }
        }
        Err(e) => Err(JsValue::from_str(&format!("Archive read error: {:?}", e))),
    }
}

/// Get the framebuffer size in bytes (RGBA format).
#[wasm_bindgen]
pub fn get_framebuffer_size() -> usize {
    // 320x240 pixels * 4 bytes per pixel = 307200 bytes
    320 * 240 * 4
}
