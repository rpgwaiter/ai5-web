//! WebAssembly entry points for the YU-NO engine.
//! 
//! This provides:
//! - MES script execution (title screen)
//! - Framebuffer access for rendering to canvas

use wasm_bindgen::prelude::*;
use ai5_core::{Vm, ArcReader};

/// Execute a MES script by path and return the framebuffer as Vec<u8> (BGRA u32 pixels).
#[wasm_bindgen]
pub fn run_script(path: &str) -> Result<Vec<u8>, String> {
    // For the title screen, we use "START.MES" from YU-NO
    let arc_path = match path.strip_prefix("mes://") {
        Some(p) => p,
        None => return Err(format!(
            "Invalid MES path. Use 'mes://<path>' format."
        )),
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
                    if let Err(_) = reader.read(&mut buffer[..]) {
                        return Err("Failed to read MES data".to_string());
                    }

                    // Parse the MES file
                    match ai5_core::mes::parse_mes(&buffer) {
                        Ok(statements) => {
                            // Create VM and execute all statements
                            let mut vm = Vm::new(statements);

                            loop {
                                if vm.pc >= vm.statements.len() {
                                    break;
                                }

                                match vm.execute(&vm.statements[vm.pc]) {
                                    Ok(_) => {}
                                    Err(e) => {
                                        eprintln!("VM error: {:?}", e);
                                    }
                                }
                            }

                            // Return the framebuffer as BGRA u32 pixels
                            let fb = vm.graphics.pixel_data();
                            Ok(fb.iter().copied().collect())
                        }
                        Err(e) => return Err(format!("MES parse error: {}", e)),
                    }
                } else {
                    return Err("Failed to read MES data".to_string());
                }
            } else {
                return Err("No .mes file found in archive".to_string());
            }
        }
        Err(e) => return Err(format!("Archive read error: {}", e)),
    }
}

/// Get the framebuffer size in bytes (RGBA format).
#[wasm_bindgen]
pub fn get_framebuffer_size() -> usize {
    // 320x240 pixels * 4 bytes per pixel = 307200 bytes
    ai5_core::graphics::SCREEN_WIDTH as usize * ai5_core::graphics::SCREEN_HEIGHT as usize * 4
}
