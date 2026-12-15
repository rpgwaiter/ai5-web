//! Graphics module for YU-NO engine port.
//! 
//! Provides framebuffer management and graphics state that VM syscalls can use.

use std::fmt;
use crate::font::rasterize_string;
use crate::gp8::Gp8Image;

/// Screen resolution of the YU-NO main surface (`game_yuno.surface_sizes[0]`, `yuno.c`).
pub const SCREEN_WIDTH: u16 = 640;
pub const SCREEN_HEIGHT: u16 = 400;

/// Graphics state that VM syscalls interact with.
#[derive(Debug, Clone)]
pub struct GraphicsState {
    /// Background image (GP8 - indexed color, transparent)
    pub background: Option<Gp8Image>,
    /// Foreground frame buffer (RGBA pixels, 320x240 = 76800 pixels)
    pub foreground: Vec<u32>,
    /// Current palette (indexed colors)
    pub palette: Vec<[u8; 4]>,
    /// Text cursor position
    pub cursor_x: u16,
    pub cursor_y: u16,
}

impl Default for GraphicsState {
    fn default() -> Self {
        // Initialize foreground to black with full alpha (BGRA)
        let fb = vec![0u32; SCREEN_WIDTH as usize * SCREEN_HEIGHT as usize];
        
        Self {
            background: None,
            foreground: fb,
            palette: vec![[0x80, 0x80, 0x80, 0xFF]; 256], // Default gray with alpha
            cursor_x: SCREEN_WIDTH,
            cursor_y: SCREEN_HEIGHT,
        }
    }
}

impl GraphicsState {
    /// Load a GP8 background image
    pub fn load_background(&mut self, gp8_image: Gp8Image) {
        self.background = Some(gp8_image);
    }

    /// Get dimensions of current foreground buffer
    pub fn size(&self) -> (u16, u16) {
        (SCREEN_WIDTH, SCREEN_HEIGHT)
    }

    /// Clear screen to black with full alpha
    pub fn clear(&mut self) {
        for pixel in &mut self.foreground {
            *pixel = 0xFF000000; // Black (BGRA: B=FF, R=G=B=0, A=FF)
        }
    }

    /// Get a pixel at (x, y) - returns BGRA as u32 or None if out of bounds
    pub fn get_pixel(&self, x: usize, y: usize) -> Option<u32> {
        let stride = SCREEN_WIDTH as usize;
        let idx = y * stride + x;
        
        if idx < self.foreground.len() {
            Some(self.foreground[idx])
        } else {
            None
        }
    }

    /// Set a pixel at (x, y) to BGRA value
    pub fn set_pixel(&mut self, x: usize, y: usize, bgra: u32) {
        let stride = SCREEN_WIDTH as usize;
        let idx = y * stride + x;
        
        if idx < self.foreground.len() {
            self.foreground[idx] = bgra;
        }
    }

    /// Move text cursor position (for multi-line text output)
    pub fn set_cursor(&mut self, x: u16, y: u16) {
        self.cursor_x = x;
        self.cursor_y = y;
    }

    /// Draw a string at the current cursor position
    pub fn draw_text_string(&mut self, text: &str, width: u16, color: u32) -> (u16, u16) {
        rasterize_string(self, text, self.cursor_x, self.cursor_y, width, color)
    }

    /// Get the current cursor position
    pub fn cursor_pos(&self) -> (u16, u16) {
        (self.cursor_x, self.cursor_y)
    }

    /// Fill a rectangle with a solid color
    pub fn fill_rect(&mut self, x: u16, y: u16, w: u16, h: u16, color: u32) {
        let stride = SCREEN_WIDTH as usize;
        
        for row in 0..h {
            let py = y.saturating_add(row);
            if py >= SCREEN_HEIGHT {
                break;
            }
            
            for col in 0..w {
                let px = x.saturating_add(col);
                if px < SCREEN_WIDTH && py < SCREEN_HEIGHT {
                    let idx = (py as usize) * stride + (px as usize);
                    self.foreground[idx] = color;
                }
            }
        }
    }

    /// Convert BGRA to RGBA (swap R and B channels for canvas compatibility)
    pub fn convert_to_rgba(bgra: u32) -> u32 {
        let b = (bgra >> 0) & 0xFF;
        let g = (bgra >> 8) & 0xFF;
        let r = (bgra >> 16) & 0xFF;
        let a = (bgra >> 24) & 0xFF;
        
        // Output as RGBA: R in high byte, then G, B, A
        ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32)
    }

    /// Set the palette for indexed color mode (used with GP8 backgrounds)
    pub fn set_palette(&mut self, index: u16, color: [u8; 4]) {
        if index < self.palette.len() as u16 {
            self.palette[index as usize] = color;
        }
    }

    /// Draw an 8-bit indexed image at (x, y), clipped to the screen.
    ///
    /// `color` entries are raw `[B, G, R, 0]` bytes from the GP8 header. The
    /// blit is opaque: index 0 is not treated as transparent yet.
    pub fn blit_indexed(&mut self, x: u16, y: u16, w: u16, h: u16, pixels: &[u8], palette: &[[u8; 4]]) {
        for row in 0..h as usize {
            let py = y as usize + row;
            if py >= SCREEN_HEIGHT as usize {
                break;
            }
            for col in 0..w as usize {
                let px = x as usize + col;
                let Some(&idx) = pixels.get(row * w as usize + col) else { return };
                if px >= SCREEN_WIDTH as usize {
                    break;
                }
                let [b, g, r, _] = palette.get(idx as usize).copied().unwrap_or([0, 0, 0, 0]);
                self.foreground[py * SCREEN_WIDTH as usize + px] =
                    0xFF000000 | (r as u32) << 16 | (g as u32) << 8 | b as u32;
            }
        }
    }

    /// Get pixel data for web rendering (as BGRA)
    pub fn pixel_data(&self) -> &[u32] {
        &self.foreground
    }

    /// Get the framebuffer size in bytes
    pub fn framebuffer_size(&self) -> usize {
        self.foreground.len() * 4 // RGBA for canvas
    }
}

/// Error type for graphics operations
#[derive(Debug)]
pub struct GraphicsError {
    pub message: String,
}

impl fmt::Display for GraphicsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Graphics error: {}", self.message)
    }
}

impl std::error::Error for GraphicsError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_screen_all_black() {
        let mut gs = GraphicsState::default();
        gs.clear();
        
        let pixel = gs.get_pixel(0, 0).unwrap();
        assert_eq!(pixel, 0xFF000000); // Black with alpha
    }

    #[test]
    fn set_and_get_pixel() {
        let mut gs = GraphicsState::default();
        gs.set_pixel(10, 20, 0xFFFF00FF); // Red
        
        let pixel = gs.get_pixel(10, 20).unwrap();
        assert_eq!(pixel, 0xFFFF00FF);
    }

    #[test]
    fn fill_rect() {
        let mut gs = GraphicsState::default();
        gs.fill_rect(0, 0, 50, 10, 0xFF00FFFF); // Cyan rectangle
        
        for y in 0..10u16 {
            for x in 0u16..50 {
                let pixel = gs.get_pixel(x as usize, y as usize).unwrap();
                assert_eq!(pixel, 0xFF00FFFF);
            }
        }
    }

    #[test]
    fn convert_bgra_to_rgba() {
        let bgra = 0xFF0000FF; // Blue (BGRA: B=FF, R=G=B=0, A=FF)
        let rgba = GraphicsState::convert_to_rgba(bgra);
        
        assert_eq!(rgba, 0x0000FFFF); // RGB(0,0,255) with alpha
    }
}
