//! Indexed-colour framebuffers for the YU-NO engine port.
//!
//! YU-NO runs at 8bpp (`game_yuno.bpp = 8` in `src/yuno.c`), so surfaces
//! store palette *indices*, not pixels: image blits, fills, text and the
//! copy/compose operations all move indices around, and the palette is
//! applied only when the frame is displayed (or converted for the web
//! frontend). Ported from the 8bpp paths of `src/gfx.c`.
//!
//! Surface sizes come from `game_yuno.surface_sizes` (`src/yuno.c`); the
//! engine stops creating surfaces at the first `{0, 0}` entry, so YU-NO
//! has five. `gfx.screen` (set by `System.set_screen_surface`, SYS 23)
//! selects which surface is displayed.

/// Surface sizes from `game_yuno.surface_sizes` (`src/yuno.c`). The sixth
/// entry is `{0, 0}` and terminates surface creation (`gfx_init_window`).
pub const SURFACE_SIZES: [(u16, u16); 5] = [
    (640, 400),
    (640, 400),
    (640, 768),
    (640, 768),
    (1696, 720),
];

/// A single indexed-colour surface. Pixels are palette indices, one byte
/// per pixel, row-major with `width` bytes per row (no padding).
#[derive(Debug, Clone)]
pub struct Surface {
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u8>,
}

impl Surface {
    fn new(width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize],
        }
    }
}

/// Display state the VM syscalls draw into: the surface array, the display
/// palette and the current text colours (`gfx.text.fg` / `gfx.text.bg`,
/// palette indices set by SYS 12).
#[derive(Debug, Clone)]
pub struct GraphicsState {
    /// One entry per surface in [`SURFACE_SIZES`].
    pub surfaces: Vec<Surface>,
    /// Surface currently displayed (`gfx.screen`); SYS 23 changes it.
    pub screen: usize,
    /// Display palette (`gfx.palette`): `[B, G, R, 0]` per entry, updated
    /// by SYS 9 (`palette_set`) and read when converting to BGRA.
    pub palette: [[u8; 4]; 256],
    /// Text foreground palette index (`gfx_text_set_colors`).
    pub text_fg: u8,
    /// Text background palette index.
    pub text_bg: u8,
    /// `gfx.hidden`: SYS 9 fn 3/4 hide/unhide the display; while hidden the
    /// renderer shows the clear colour (C `gfx_display_hide`).
    pub hidden: bool,
}

impl Default for GraphicsState {
    fn default() -> Self {
        Self {
            surfaces: SURFACE_SIZES.iter().map(|&(w, h)| Surface::new(w, h)).collect(),
            screen: 0,
            palette: [[0, 0, 0, 0]; 256],
            text_fg: 0,
            text_bg: 0,
            hidden: false,
        }
    }
}

/// Rectangle clip shared by the copy operations: ports `gfx_copy_clip` in
/// `src/gfx.c`. Returns the clipped source rect and destination origin, or
/// `None` when nothing would be drawn (C warns "Invalid copy").
pub(crate) fn copy_clip(
    src: &Surface,
    src_x: i32,
    src_y: i32,
    mut w: i32,
    mut h: i32,
    dst: &Surface,
    dst_x: i32,
    dst_y: i32,
) -> Option<(i32, i32, i32, i32, i32, i32)> {
    let (mut sx, mut sy, mut dx, mut dy) = (src_x, src_y, dst_x, dst_y);
    if sx < 0 {
        w += sx;
        dx -= sx;
        sx = 0;
    }
    if sy < 0 {
        h += sy;
        dy -= sy;
        sy = 0;
    }
    if dx < 0 {
        w += dx;
        sx -= dx;
        dx = 0;
    }
    if dy < 0 {
        h += dy;
        sy -= dy;
        dy = 0;
    }
    if sx + w > src.width as i32 {
        w = src.width as i32 - sx;
    }
    if sy + h > src.height as i32 {
        h = src.height as i32 - sy;
    }
    if dx + w > dst.width as i32 {
        w = dst.width as i32 - dx;
    }
    if dy + h > dst.height as i32 {
        h = dst.height as i32 - dy;
    }
    if w <= 0 || h <= 0 {
        return None;
    }
    Some((sx, sy, w, h, dx, dy))
}

/// Rectangle clip for the fill/swap operations: ports `gfx_fill_clip` in
/// `src/gfx.c`. Returns the clipped rect or `None` (C warns "Invalid fill").
pub(crate) fn fill_clip(s: &Surface, x: i32, y: i32, mut w: i32, mut h: i32) -> Option<(i32, i32, i32, i32)> {
    let (mut rx, mut ry) = (x, y);
    if rx < 0 {
        w += rx;
        rx = 0;
    }
    if ry < 0 {
        h += ry;
        ry = 0;
    }
    if rx + w > s.width as i32 {
        w = s.width as i32 - rx;
    }
    if ry + h > s.height as i32 {
        h = s.height as i32 - ry;
    }
    if w <= 0 || h <= 0 {
        return None;
    }
    Some((rx, ry, w, h))
}

impl GraphicsState {
    /// `gfx_get_surface`: invalid indices warn and fall back to surface 0.
    /// The caller (VM) is responsible for the warning; this only resolves.
    pub fn resolve_surface(&self, i: usize) -> usize {
        if i < self.surfaces.len() {
            i
        } else {
            0
        }
    }

    pub fn surface(&self, i: usize) -> Option<&Surface> {
        self.surfaces.get(i)
    }

    /// `gfx_indexed_fill` via `gfx_fill` (SYS 10 function 2 / `gfx_text_fill`).
    pub fn fill(&mut self, i: usize, x: i32, y: i32, w: i32, h: i32, c: u8) -> bool {
        let Some(s) = self.surfaces.get(i) else {
            return false;
        };
        let Some((rx, ry, rw, rh)) = fill_clip(s, x, y, w, h) else {
            return false;
        };
        let s = &mut self.surfaces[i];
        for row in 0..rh {
            let start = ((ry + row) as usize) * s.width as usize + rx as usize;
            for col in 0..rw {
                s.pixels[start + col as usize] = c;
            }
        }
        true
    }

    /// `gfx_indexed_swap_colors`: swap two palette indices inside a rect
    /// (`gfx_swap_colors`, used by SYS 10 function 4).
    pub fn swap_colors(&mut self, i: usize, x: i32, y: i32, w: i32, h: i32, c1: u8, c2: u8) -> bool {
        let Some(s) = self.surfaces.get(i) else {
            return false;
        };
        let Some((rx, ry, rw, rh)) = fill_clip(s, x, y, w, h) else {
            return false;
        };
        let s = &mut self.surfaces[i];
        for row in 0..rh {
            let start = ((ry + row) as usize) * s.width as usize + rx as usize;
            for col in 0..rw {
                let p = &mut s.pixels[start + col as usize];
                if *p == c1 {
                    *p = c2;
                } else if *p == c2 {
                    *p = c1;
                }
            }
        }
        true
    }

    /// `gfx_indexed_copy`: straight index blit between surfaces
    /// (`gfx_copy`, SYS 10 function 0).
    pub fn copy(
        &mut self,
        src_x: i32,
        src_y: i32,
        w: i32,
        h: i32,
        src_i: usize,
        dst_x: i32,
        dst_y: i32,
        dst_i: usize,
    ) -> bool {
        if src_i >= self.surfaces.len() || dst_i >= self.surfaces.len() {
            return false;
        }
        let clip = {
            let (src, dst) = (&self.surfaces[src_i], &self.surfaces[dst_i]);
            copy_clip(src, src_x, src_y, w, h, dst, dst_x, dst_y)
        };
        let Some((sx, sy, rw, rh, dx, dy)) = clip else {
            return false;
        };
        for row in 0..rh {
            let src_start = ((sy + row) as usize) * self.surfaces[src_i].width as usize + sx as usize;
            let dst_start = ((dy + row) as usize) * self.surfaces[dst_i].width as usize + dx as usize;
            let src_row = self.surfaces[src_i].pixels[src_start..src_start + rw as usize].to_vec();
            self.surfaces[dst_i].pixels[dst_start..dst_start + rw as usize].copy_from_slice(&src_row);
        }
        true
    }

    /// `_gfx_indexed_copy_masked`: blit only pixels whose index differs from
    /// `mask_color` (`gfx_copy_masked`, SYS 10 function 1).
    pub fn copy_masked(
        &mut self,
        src_x: i32,
        src_y: i32,
        w: i32,
        h: i32,
        src_i: usize,
        dst_x: i32,
        dst_y: i32,
        dst_i: usize,
        mask_color: u8,
    ) -> bool {
        if src_i >= self.surfaces.len() || dst_i >= self.surfaces.len() {
            return false;
        }
        let clip = {
            let (src, dst) = (&self.surfaces[src_i], &self.surfaces[dst_i]);
            copy_clip(src, src_x, src_y, w, h, dst, dst_x, dst_y)
        };
        let Some((sx, sy, rw, rh, dx, dy)) = clip else {
            return false;
        };
        for row in 0..rh {
            let src_start = ((sy + row) as usize) * self.surfaces[src_i].width as usize + sx as usize;
            let dst_start = ((dy + row) as usize) * self.surfaces[dst_i].width as usize + dx as usize;
            for col in 0..rw as usize {
                if self.surfaces[src_i].pixels[src_start + col] != mask_color {
                    self.surfaces[dst_i].pixels[dst_start + col] =
                        self.surfaces[src_i].pixels[src_start + col];
                }
            }
        }
        true
    }

    /// `gfx_indexed_copy_swap`: exchange the src and dst rects pixel-wise
    /// (`gfx_copy_swap`, SYS 10 function 3).
    pub fn copy_swap(
        &mut self,
        src_x: i32,
        src_y: i32,
        w: i32,
        h: i32,
        src_i: usize,
        dst_x: i32,
        dst_y: i32,
        dst_i: usize,
    ) -> bool {
        if src_i >= self.surfaces.len() || dst_i >= self.surfaces.len() {
            return false;
        }
        let clip = {
            let (src, dst) = (&self.surfaces[src_i], &self.surfaces[dst_i]);
            copy_clip(src, src_x, src_y, w, h, dst, dst_x, dst_y)
        };
        let Some((sx, sy, rw, rh, dx, dy)) = clip else {
            return false;
        };
        for row in 0..rh {
            let src_start = ((sy + row) as usize) * self.surfaces[src_i].width as usize + sx as usize;
            let dst_start = ((dy + row) as usize) * self.surfaces[dst_i].width as usize + dx as usize;
            for col in 0..rw as usize {
                self.surfaces[src_i].pixels.swap(src_start + col, dst_start + col);
            }
        }
        true
    }

    /// `gfx_indexed_compose`: copy the bg rect, then blit the fg rect over it
    /// with masking (`gfx_compose`, SYS 10 function 5).
    #[allow(clippy::too_many_arguments)]
    pub fn compose(
        &mut self,
        fg_x: i32,
        fg_y: i32,
        w: i32,
        h: i32,
        fg_i: usize,
        bg_x: i32,
        bg_y: i32,
        bg_i: usize,
        dst_x: i32,
        dst_y: i32,
        dst_i: usize,
        mask_color: u8,
    ) -> bool {
        let ok_bg = self.copy(bg_x, bg_y, w, h, bg_i, dst_x, dst_y, dst_i);
        let ok_fg = self.copy_masked(fg_x, fg_y, w, h, fg_i, dst_x, dst_y, dst_i, mask_color);
        ok_bg || ok_fg
    }

    /// `gfx_invert_colors`: XOR every index in the rect with 0xF (note: *not*
    /// a full inversion — `*p ^= 0xf` in `src/gfx.c`, SYS 10 function 6).
    pub fn invert_colors(&mut self, i: usize, x: i32, y: i32, w: i32, h: i32) -> bool {
        let Some(s) = self.surfaces.get(i) else {
            return false;
        };
        let Some((rx, ry, rw, rh)) = fill_clip(s, x, y, w, h) else {
            return false;
        };
        let s = &mut self.surfaces[i];
        for row in 0..rh {
            let start = ((ry + row) as usize) * s.width as usize + rx as usize;
            for col in 0..rw {
                s.pixels[start + col as usize] ^= 0xF;
            }
        }
        true
    }

    /// `gfx_indexed_draw_cg`: blit a decoded CG's index pixels at (x, y).
    /// C asserts the CG fits the surface; the port clips instead and reports
    /// whether anything was drawn (the caller warns).
    pub fn draw_cg(&mut self, i: usize, x: i32, y: i32, w: u16, h: u16, pixels: &[u8]) -> bool {
        let Some(s) = self.surfaces.get(i) else {
            return false;
        };
        let (sw, sh) = (s.width as i32, s.height as i32);
        let (w, h) = (w as i32, h as i32);
        if x < 0 || y < 0 || x + w > sw || y + h > sh {
            return false;
        }
        let s = &mut self.surfaces[i];
        for row in 0..h as usize {
            let dst = (y as usize + row) * s.width as usize + x as usize;
            let src = row as usize * w as usize;
            if src + w as usize <= pixels.len() {
                s.pixels[dst..dst + w as usize].copy_from_slice(&pixels[src..src + w as usize]);
            }
        }
        true
    }

    /// Set one pixel's palette index (clipped). Used by glyph blits.
    pub fn set_index(&mut self, i: usize, x: i32, y: i32, c: u8) -> bool {
        let Some(s) = self.surfaces.get(i) else {
            return false;
        };
        if x < 0 || y < 0 || x as usize >= s.width as usize || y as usize >= s.height as usize {
            return false;
        }
        let s = &mut self.surfaces[i];
        s.pixels[y as usize * s.width as usize + x as usize] = c;
        true
    }

    /// Number of non-zero pixels on the screen surface (debug aid).
    pub fn non_black_count(&self) -> usize {
        match self.surfaces.get(self.screen) {
            Some(s) => s.pixels.iter().filter(|&&p| p != 0).count(),
            None => 0,
        }
    }

    /// Convert the screen surface to BGRA `u32`s through the display palette
    /// (`0xAARRGGBB`, alpha always 0xFF), the format the web frontend
    /// consumes. C leaves this to SDL's 8bpp display path.
    pub fn to_bgra(&self) -> Vec<u32> {
        let Some(s) = self.surfaces.get(self.screen) else {
            return Vec::new();
        };
        if self.hidden {
            // C: hidden shows the renderer clear colour (opaque black).
            return vec![0xFF00_0000; s.pixels.len()];
        }
        s.pixels
            .iter()
            .map(|&idx| {
                let [b, g, r, _] = self.palette[idx as usize];
                0xFF000000 | (r as u32) << 16 | (g as u32) << 8 | b as u32
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_surfaces_match_yuno_sizes() {
        let gs = GraphicsState::default();
        assert_eq!(gs.surfaces.len(), 5);
        for (s, (w, h)) in gs.surfaces.iter().zip(SURFACE_SIZES) {
            assert_eq!((s.width, s.height), (w, h));
        }
        assert_eq!(gs.screen, 0);
    }

    #[test]
    fn fill_writes_indices_and_clips() {
        let mut gs = GraphicsState::default();
        assert!(gs.fill(0, -10, -10, 20, 20, 3));
        // Only the 10x10 bottom-right quadrant of the rect lands on screen.
        assert_eq!(gs.surfaces[0].pixels[0], 3);
        assert_eq!(gs.surfaces[0].pixels[9 * 640 + 9], 3);
        assert_eq!(gs.surfaces[0].pixels[10 * 640 + 10], 0);
        // A rect entirely off-screen draws nothing.
        assert!(!gs.fill(0, 700, 500, 10, 10, 1));
    }

    #[test]
    fn swap_colors_exchanges_two_indices() {
        let mut gs = GraphicsState::default();
        gs.fill(0, 0, 0, 4, 4, 1);
        gs.surfaces[0].pixels[5] = 2; // (5, 0): outside the 4x4 rect
        gs.surfaces[0].pixels[641] = 2; // (1, 1): inside the rect
        assert!(gs.swap_colors(0, 0, 0, 4, 4, 1, 2));
        // Inside the rect: 1s became 2s, and the pre-existing 2 at (1,1) became 1.
        assert_eq!(gs.surfaces[0].pixels[0], 2);
        assert_eq!(gs.surfaces[0].pixels[641], 1);
        assert_eq!(gs.surfaces[0].pixels[5], 2); // untouched (outside rect)
    }

    #[test]
    fn copy_between_surfaces() {
        let mut gs = GraphicsState::default();
        gs.fill(1, 8, 8, 2, 2, 7);
        assert!(gs.copy(8, 8, 2, 2, 1, 0, 0, 0));
        assert_eq!(gs.surfaces[0].pixels[0], 7);
        assert_eq!(gs.surfaces[0].pixels[640 + 1], 7);
        assert_eq!(gs.surfaces[0].pixels[2], 0);
    }

    #[test]
    fn copy_masked_skips_mask_color() {
        let mut gs = GraphicsState::default();
        gs.fill(1, 0, 0, 2, 1, 5);
        gs.surfaces[1].pixels[1] = 0; // mask color
        assert!(gs.copy_masked(0, 0, 2, 1, 1, 10, 10, 0, 0));
        assert_eq!(gs.surfaces[0].pixels[10 * 640 + 10], 5);
        assert_eq!(gs.surfaces[0].pixels[10 * 640 + 11], 0);
    }

    #[test]
    fn invert_colors_xors_low_nibble() {
        let mut gs = GraphicsState::default();
        gs.fill(0, 0, 0, 1, 1, 0b0001_0010);
        assert!(gs.invert_colors(0, 0, 0, 1, 1));
        assert_eq!(gs.surfaces[0].pixels[0], 0b0001_1101); // ^ 0xF
    }

    #[test]
    fn draw_cg_blits_indices() {
        let mut gs = GraphicsState::default();
        let pixels = [1u8, 2, 3, 4];
        assert!(gs.draw_cg(0, 5, 6, 2, 2, &pixels));
        assert_eq!(gs.surfaces[0].pixels[6 * 640 + 5], 1);
        assert_eq!(gs.surfaces[0].pixels[6 * 640 + 6], 2);
        assert_eq!(gs.surfaces[0].pixels[7 * 640 + 5], 3);
        assert_eq!(gs.surfaces[0].pixels[7 * 640 + 6], 4);
        // Overlapping the edge is rejected, as the C assert would fail.
        assert!(!gs.draw_cg(0, 639, 399, 2, 2, &pixels));
    }

    #[test]
    fn to_bgra_applies_palette() {
        let mut gs = GraphicsState::default();
        gs.palette[2] = [0x11, 0x22, 0x33, 0];
        gs.fill(0, 3, 3, 1, 1, 2);
        let fb = gs.to_bgra();
        assert_eq!(fb[3 * 640 + 3], 0xFF332211);
        assert_eq!(fb[0], 0xFF000000);
    }

    #[test]
    fn compose_layers_bg_then_masked_fg() {
        let mut gs = GraphicsState::default();
        gs.fill(1, 0, 0, 2, 1, 4); // bg
        gs.fill(2, 0, 0, 2, 1, 9); // fg
        gs.surfaces[2].pixels[1] = 0; // masked out
        assert!(gs.compose(0, 0, 2, 1, 2, 0, 0, 1, 5, 5, 0, 0));
        // fg (0,0) lands on dst (5,5); fg (1,0) is the mask colour, so the
        // bg copied underneath shows through at (6,5).
        assert_eq!(gs.surfaces[0].pixels[5 * 640 + 5], 9);
        assert_eq!(gs.surfaces[0].pixels[5 * 640 + 6], 4);
    }

    #[test]
    fn hidden_renders_black() {
        // SYS 9 fn 3/4 hide/unhide: while hidden the display shows the
        // renderer clear colour (opaque black), C `gfx_display_hide`.
        let mut gs = GraphicsState::default();
        gs.fill(0, 0, 0, 4, 4, 7);
        gs.palette[7] = [255, 255, 255, 0];
        assert_eq!(gs.to_bgra()[0], 0xFF_FF_FF_FF);
        gs.hidden = true;
        assert_eq!(gs.to_bgra()[0], 0xFF_00_00_00);
        gs.hidden = false;
        assert_eq!(gs.to_bgra()[0], 0xFF_FF_FF_FF);
    }
}