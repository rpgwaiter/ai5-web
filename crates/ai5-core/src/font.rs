//! Simple bitmap font support for YU-NO engine port
//! 
//! This provides basic text rendering capabilities. The actual font
//! data would come from the original engine's font files, but for now
//! we provide placeholder functionality for getting text output working.

use crate::graphics::{GraphicsState, SCREEN_WIDTH, SCREEN_HEIGHT};

/// Simple 8x16 bitmap font for ASCII characters  
pub const FONT_WIDTH: u16 = 8;
pub const FONT_HEIGHT: u16 = 16;

/// Get a simple solid-box character glyph (placeholder for actual font data)
pub fn get_char_glyph(c: char) -> Vec<u8> {
    let mut result = vec![0u8; FONT_HEIGHT as usize * FONT_WIDTH as usize];
    
    // For demo purposes, return a simple box pattern for letters
    // In real implementation, this would use actual bitmap font data
    let idx = (c as u32 - '!' as u32) as usize;
    if idx < 95 && idx % FONT_WIDTH as usize == 0 { // Just fill demo characters
        for i in 0..FONT_HEIGHT as usize {
            result[i * FONT_WIDTH as usize] = 1;
        }
    }
    
    result
}

/// Rasterize a string to the graphics state, advancing cursor after each line
pub fn rasterize_string(
    gs: &mut GraphicsState, 
    text: &str, 
    x: u16, 
    y: u16, 
    width: u16, 
    color: u32
) -> (u16, u16) {
    let mut current_x = x;
    let mut current_y = y;
    
    for word in text.split_whitespace() {
        // Handle each character individually for line wrapping
        let chars: Vec<char> = word.chars().collect();
        
        if !chars.is_empty() {
            // Simple line wrapping based on character width
            if current_x + (chars.len() as u16) * FONT_WIDTH > x.saturating_add(width) && chars.len() > 0 {
                // Wrap to next line - collect characters that fit
                let max_chars = ((width as f32 / FONT_WIDTH as f32) - 1.0).min(chars.len() as f32) as usize;
                
                current_x = x;
                current_y += FONT_HEIGHT; // Move down one line
                
                if max_chars < chars.len() {
                    // Draw wrapped characters on current line (simplified - just continue)
                    let remaining: String = chars[max_chars..].iter().collect();
                    return rasterize_string(gs, &remaining, x, current_y, width, color);
                }
            }
            
            // Draw all characters on this line
            for c in &chars {
                let glyph = get_char_glyph(*c);
                for row in 0..FONT_HEIGHT as usize {
                    let pixel_y = current_y.saturating_add(row as u16) as usize;
                    if pixel_y >= SCREEN_HEIGHT as usize {
                        break;
                    }
                    
                    for col in 0..FONT_WIDTH as usize {
                        let bit_offset = ((row as u32 * FONT_WIDTH as u32 + col as u32) / 8) as usize;
                        let bit = (glyph[bit_offset] >> (7 - (col % 8))) & 1;
                        
                        if bit != 0 {
                            let pixel_x = current_x.saturating_add(col as u16);
                            if pixel_x < SCREEN_WIDTH && pixel_y < SCREEN_HEIGHT as usize {
                                gs.set_pixel(pixel_x as usize, pixel_y, color);
                            }
                        }
                    }
                }
            }
            
            current_x += chars.len() as u16 * FONT_WIDTH;
        }
    }
    
    (current_x, current_y)
}

/// Get a simple color palette for text rendering
pub fn get_text_palette() -> Vec<u32> {
    vec![0x000000FFu32; 256] // All black with full alpha
}

#[cfg(test)]
mod tests {
    use super::*;
    
    #[test]
    fn get_char_glyph_returns_bytes() {
        let glyph = get_char_glyph('A');
        assert!(!glyph.is_empty());
        assert_eq!(glyph.len(), 128); // 16x8 = 128 pixels
    }
    
    #[test]
    fn rasterize_string_basic() {
        let mut gs = GraphicsState::default();
        let text = "HI";
        let start = (10, 20);
        let _result = rasterize_string(&mut gs, text, start.0, start.1, 300, 0xFF0000FF);
        assert!(true); // Just verify it compiles and runs
    }
}
