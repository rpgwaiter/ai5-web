//! Graphics module for YU-NO engine port.
//! 
//! Provides framebuffer management and graphics state that VM syscalls can use.

use std::fmt::{Display, Debug};
use crate::config::{Config, ConfigError};
use crate::gp8::Gp8Image;

/// Maximum screen resolution (320x240 for YU-NO)
pub const SCREEN_WIDTH: u16 = 320;
pub const SCREEN_HEIGHT: u16 = 240;

/// Graphics state that VM syscalls interact with.
#[derive(Debug)]
pub struct GraphicsState {
    /// Background image (GP8)
    pub background: Option<Gp8Image>,
    /// Foreground frame buffer (RGBA pixels)
    pub foreground: Vec<u32>, // RGBA pixels, width*height pixels
    /// Current palette (indexed colors)
    pub palette: Vec<u32>,  // BGR565 or similar
    /// Text cursor position
    pub cursor_x: u16,
    pub cursor_y: u16,
}

impl Default for GraphicsState {
    fn default() -> Self {
        let mut fb = vec![0u32; ((SCREEN_WIDTH as u32) * (SCREEN_HEIGHT as u32)) as usize];
        
        // Initialize foreground to black
        for pixel in &mut fb {
            *pixel = 0x00000000;
        }
        
        Self {
            background: None,
            foreground: fb,
            palette: vec![0u32; 256],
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
        let width = SCREEN_WIDTH;
        let height = SCREEN_HEIGHT;
        (width, height)
    }

    /// Clear screen to black
    pub fn clear(&mut self) {
        for pixel in &mut self.foreground {
            *pixel = 0x00000000;
        }
    }

    /// Get a pixel at (x, y) - returns RGBA as u32 in BGRA format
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

    /// Move text cursor position
    pub fn set_cursor(&mut self, x: u16, y: u16) {
        self.cursor_x = x;
        self.cursor_y = y;
    }
}

/// Error type for graphics operations
#[derive(Debug)]
pub struct GraphicsError {
    pub message: String,
}

impl Display for GraphicsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Graphics error: {}", self.message)
    }
}

impl std::error::Error for GraphicsError {}
