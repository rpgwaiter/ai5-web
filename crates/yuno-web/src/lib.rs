//! WebAssembly entry points for the YU-NO engine.
//! 
//! This provides:
//! - MES script execution (title screen)
//! - Framebuffer access for rendering to canvas

use wasm_bindgen::prelude::*;
use ai5_core::{Vm, Archive, Compression};
use std::fs::File;
use std::io::BufReader;

/// Execute a MES script by path and return the framebuffer as Vec<u8> (BGRA u32 pixels).
#[wasm_bindgen]
pub fn run_script(path: &str) -> Result<Vec<u8>, String> {
    // For the title screen, we use "MES.ARC" from YU-NO
    let arc_path = match path.strip_prefix("mes://") {
        Some(p) => p,
        None => return Err(format!(
            "Invalid MES path. Use 'mes://<path>' format."
        )),
    };

    // Try to open the archive file
    let file = File::open(arc_path).map_err(|e| format!("Failed to open archive: {}", e))?;
    let reader = BufReader::new(file);
    
    match Archive::open(reader) {
        Ok(mut archive) => {
            // Find and read the MES file
            let mes_name = format!("{}.MES", arc_path.trim_end_matches(".ARC"));
            match archive.read_by_name(&mes_name, Compression::Lzss) {
                Ok(buffer) => {
                    // Parse the MES script
                    match ai5_core::mes::parse_script(&buffer) {
                        Ok(script) => {
                            // Create VM and execute all statements
                            let mut vm = Vm::new(script.statements);

                            loop {
                                if vm.pc >= vm.statements.len() {
                                    break;
                                }

                                match vm.execute() {
                                    Ok(_) => {}
                                    Err(e) => {
                                        eprintln!("VM error: {:?}", e);
                                    }
                                }
                            }

                            // Return the framebuffer as BGRA u32 pixels
                            let fb = vm.graphics.pixel_data();
                            let mut result = Vec::with_capacity(fb.len() * 4);
                            for &pixel in fb {
                                result.extend_from_slice(&pixel.to_le_bytes());
                            }
                            Ok(result)
                        }
                        Err(e) => return Err(format!("MES parse error: {}", e)),
                    }
                }
                Err(e) => return Err(format!("Failed to read MES data: {}", e)),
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
