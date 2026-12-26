//! Text glyph rasterization for YU-NO's indexed surfaces.
//!
//! Ports the indexed-colour text path of `src/text.c`:
//! [`FontLibrary::set_size`] is `gfx_text_set_size` / `font_insert`, and
//! [`FontLibrary::draw_glyph`] is `gfx_text_draw_glyph_indexed` +
//! `glyph_blit_indexed`. SDL_ttf is replaced by `fontdue`; the glyph
//! placement math (`y_off`, baseline at `ascent`) follows the C exactly.
//!
//! Divergences from C (also recorded in `docs/mes-format.md` section 7):
//! - Solid rendering is approximated by thresholding fontdue's antialiased
//!   coverage (SDL_ttf renders mono/1-bit in Solid mode; FreeType's mono
//!   paints partial strokes a half-coverage threshold would drop).
//! - `TTF_STYLE_BOLD` (the `weight` argument of SYS 0) has no fontdue
//!   equivalent and is ignored.
//! - Kerning is not applied: the Japanese layout advances a fixed `char_space`
//!   per character in `vm_draw_text`, so glyph advances never affect layout.
//!   The English path (`yuno_eng_draw_text`) does advance per glyph, through
//!   [`FontLibrary::char_width`].

use std::collections::HashMap;
use std::rc::Rc;

use fontdue::{Font, FontSettings};

use crate::graphics::GraphicsState;
use crate::s2u;

/// Coverage at which a Solid-rendered (mono) glyph pixel counts as on.
/// fontdue only produces antialiased coverage; C's indexed blit paints
/// mono glyphs at full strength (`text_antialias = false`), so the port
/// approximates the mono raster by thresholding. FreeType's mono renderer
/// paints partial strokes that half-coverage would drop, so the threshold
/// sits lower.
const MONO_COVERAGE: u8 = 64;



/// A rasterized glyph: coverage bitmap plus its placement relative to the
/// pen and the baseline. Cached per (size, char).
struct Glyph {
    /// Left edge of the bitmap relative to the pen (may be negative).
    xmin: i32,
    /// Distance from the baseline up to the bitmap top, in pixels.
    top: i32,
    width: usize,
    height: usize,
    /// `width * height` coverage bytes, row 0 at the top.
    coverage: Vec<u8>,
}

/// A font opened at one pixel size — the `struct font` cache of `text.c`
/// (`font_lookup` / `font_insert`, keyed by size). The parsed face itself is
/// shared: fontdue rasterizes at any size from one `Font`.
struct SizedFont {
    font: Rc<Font>,
    size: u16,
    /// `TTF_FontAscent` for the face: the ascender scaled to `size`, rounded
    /// up (`FT_CEIL(FT_MulFix(face->ascender, scale))`; `outline_val` is 0
    /// for the non-outline font `cur_font->id`).
    ascent: i32,
    /// Vertical offset subtracted from the draw y before blitting, computed
    /// by `font_insert` for the 8bpp path (the `-1` variant).
    y_off: i32,
}

/// The engine's font state: the bundled faces plus the size cache.
/// YU-NO selects [`Self::set_size`] through SYS 0; with `yuno_eng` unset,
/// sizes up to 18 use the "small" face (DotGothic16), larger sizes the
/// "large" face (Kosugi), matching `gfx_text_set_size`'s `size <= 18 ?
/// FONT_SMALL : FONT_LARGE`. With `yuno_eng` set (the English TLWiki
/// build) every size uses the "eng" face, matching C's `yuno_eng ?
/// FONT_ENG : ...`. C pairs the ENG build with `msgothic.ttc` face 1
/// (MS PGothic, `gfx_text_init` in text.c); the host supplies that
/// collection when present and [`FontLibrary::set_eng_font`] extracts the
/// face. Without it the page falls back to Kosugi — see docs §7.
#[derive(Default)]
pub struct FontLibrary {
    small: Option<Rc<Font>>,
    large: Option<Rc<Font>>,
    /// `FONT_ENG` (`text.c`): the English build's face, used at every size
    /// when `yuno_eng` is set.
    eng: Option<Rc<Font>>,
    /// `cur_font`: the font of the most recent `set_size` call.
    current: Option<Rc<SizedFont>>,
    sized: HashMap<u16, Rc<SizedFont>>,
    cache: HashMap<(u16, u32), Rc<Glyph>>,
}

impl FontLibrary {
    pub fn new() -> Self {
        Self::default()
    }

    /// Save-state capture: the size of the most recent `set_size` call
    /// (C's `cur_font`). The caches themselves rebuild from the faces.
    pub fn current_size(&self) -> Option<u16> {
        self.current.as_ref().map(|f| f.size)
    }

    /// Save-state restore: re-select the size the snapshot captured, the
    /// same path `set_size` takes; glyph caches refill on demand. `None`
    /// clears the selection, matching a snapshot taken before any `set_size`.
    /// `yuno_eng` must be the snapshot's flag: face selection depends on it.
    pub fn restore_size(&mut self, size: Option<u16>, yuno_eng: bool) {
        match size {
            Some(size) => {
                self.set_size(size, yuno_eng);
            }
            None => {
                self.current = None;
            }
        }
    }

    /// C's `gfx_text_size_char`: the glyph advance width at the current
    /// font's size. SDL_ttf hands back an integer advance; fontdue's
    /// fractional advance rounds (docs §7).
    pub fn char_width(&self, ch: char) -> u32 {
        match self.current.as_ref() {
            Some(f) => f.font.metrics(ch, f.size as f32).advance_width.round().max(0.0) as u32,
            None => 0,
        }
    }

    /// Register the small face (DotGothic16, `FONT_SMALL` in `text.c`).
    pub fn set_small_font(&mut self, bytes: &[u8]) -> Result<(), String> {
        let font = Font::from_bytes(bytes, FontSettings::default())
            .map_err(|e| format!("small font: {}", e))?;
        self.small = Some(Rc::new(font));
        self.invalidate();
        Ok(())
    }

    /// Register the large face (Kosugi, `FONT_LARGE` in `text.c`).
    pub fn set_large_font(&mut self, bytes: &[u8]) -> Result<(), String> {
        let font = Font::from_bytes(bytes, FontSettings::default())
            .map_err(|e| format!("large font: {}", e))?;
        self.large = Some(Rc::new(font));
        self.invalidate();
        Ok(())
    }

    /// Register the English face (`FONT_ENG` in `text.c`), used at every
    /// size when `yuno_eng` is set. Accepts a bare font or a TrueType
    /// collection: C's `gfx_text_init` pairs `msgothic.ttc` with face 1
    /// (MS PGothic) for the ENG build, so a `ttcf` is extracted to that
    /// face before rasterizing.
    pub fn set_eng_font(&mut self, bytes: &[u8]) -> Result<(), String> {
        let extracted;
        let bytes: &[u8] = if bytes.starts_with(b"ttcf") {
            extracted = extract_ttc_face(bytes, 1).map_err(|e| format!("eng font: {}", e))?;
            &extracted
        } else {
            bytes
        };
        let font = Font::from_bytes(bytes, FontSettings::default())
            .map_err(|e| format!("eng font: {}", e))?;
        self.eng = Some(Rc::new(font));
        self.invalidate();
        Ok(())
    }

    fn invalidate(&mut self) {
        self.sized.clear();
        self.cache.clear();
        self.current = None;
    }

    /// `gfx_text_set_size`: look up (or open) the font for `size` and make
    /// it current. Returns false when the needed face was never registered
    /// (C would `ERROR` out on a missing font file; the port degrades to
    /// invisible text so the run continues).
    pub fn set_size(&mut self, size: u16, yuno_eng: bool) -> bool {
        if let Some(f) = self.sized.get(&size) {
            self.current = Some(Rc::clone(f));
            return true;
        }
        // `gfx_text_set_size`: yuno_eng -> FONT_ENG, else size <= 18 ->
        // FONT_SMALL, else FONT_LARGE. C's font table is keyed by size
        // alone, so a cached size keeps its face even if the flag flipped
        // (it never does in practice — set once at startup).
        let base = if yuno_eng {
            self.eng.as_ref()
        } else if size <= 18 {
            self.small.as_ref()
        } else {
            self.large.as_ref()
        };
        let Some(base) = base else {
            return false;
        };
        let sf = Rc::new(self.insert_font(Rc::clone(base), size));
        self.sized.insert(size, Rc::clone(&sf));
        self.current = Some(sf);
        true
    }

    /// `font_insert`: compute `ascent` and the 8bpp `y_off` for a fresh font.
    fn insert_font(&self, font: Rc<Font>, size: u16) -> SizedFont {
        let size_f = size as f32;
        // TTF_FontAscent: ceil of the face ascender scaled to the point size.
        let ascent = font
            .horizontal_line_metrics(size_f)
            .map(|m| m.ascent.ceil() as i32)
            .unwrap_or(size as i32);
        // max_y of 'A' = sz_top = bitmap top above the baseline.
        let a = font.metrics('A', size_f);
        let max_y = a.ymin + a.height as i32;
        // font_insert (bpp == 8 branch):
        //   y_off  = ascent - size;
        //   y_off += (size - (max_y - 2)) / 2;
        //   y_off -= 1;
        let y_off = ascent - size as i32 + (size as i32 - (max_y - 2)) / 2 - 1;
        SizedFont {
            font,
            size,
            ascent,
            y_off,
        }
    }

    /// Rasterize `ch` at the current font's size, with a per-(size, char)
    /// cache. Returns `None` when no font is current (C: `if (!cur_font)
    /// return 0`).
    fn glyph(&mut self, ch: u32) -> Option<Rc<Glyph>> {
        let sf = self.current.clone()?;
        let key = (sf.size, ch);
        if let Some(g) = self.cache.get(&key) {
            return Some(Rc::clone(g));
        }
        // Characters outside Unicode rasterize empty; C would fail inside
        // TTF_RenderGlyph and ERROR out. The port keeps the run alive with
        // an empty glyph (documented divergence).
        let ch = char::from_u32(ch).unwrap_or('\0');
        let (m, coverage) = sf.font.rasterize(ch, sf.size as f32);
        let g = Rc::new(Glyph {
            xmin: m.xmin,
            top: m.ymin + m.height as i32,
            width: m.width,
            height: m.height,
            coverage,
        });
        self.cache.insert(key, Rc::clone(&g));
        Some(g)
    }

    /// `gfx_text_draw_glyph_indexed` + `glyph_blit_indexed`: draw one glyph
    /// at (x, y) on surface `i` in the text foreground colour.
    ///
    /// `x`/`y` are pixel coordinates in the surface (callers pass
    /// `cursor_x * 8` and `cursor_y`, per `vm_draw_text`).
    pub fn draw_glyph(&mut self, gs: &mut GraphicsState, i: usize, x: i32, y: i32, ch: u32) {
        let Some(sf) = self.current.clone() else {
            return; // C: `if (!cur_font) return 0;`
        };
        let Some(g) = self.glyph(ch) else {
            return;
        };
        let (dst_w, dst_h) = match gs.surfaces.get(i) {
            Some(dst) => (dst.width as i32, dst.height as i32),
            None => return,
        };

        // `y -= cur_font->y_off` then blit at (x, y).
        let y = y - sf.y_off;
        // Within the rendered glyph surface the baseline sits at `ascent`
        // (SDL_ttf's `pos_y = F26Dot6(font->ascent)`), so the bitmap top is
        // at `ascent - top` below the surface top.
        // Horizontally the ink must not start left of the pen: C blits the
        // rendered surface at the pen x, and the scripts clear text with
        // fill_bg rects that start at the pen column, so a negative left
        // bearing (the 'j' hook) would ink outside the cleared rect and
        // leave permanent specks (P07_1 dialogue artifact).
        let bx = x + g.xmin.max(0);
        let by = y + sf.ascent - g.top;

        // glyph_blit_indexed clipping, including the bottom overflow guard:
        //   glyph_h = min(cur_font->y_off + cur_font->size, glyph_h);
        let mut gw = g.width as i32;
        let mut gh = g.height as i32;
        let mut gx = 0;
        let mut gy = 0;
        if bx < 0 {
            gw += bx;
            gx -= bx;
        }
        if by < 0 {
            gh += by;
            gy -= by;
        }
        if bx + gw > dst_w {
            gw = dst_w - bx;
        }
        if by + gh > dst_h {
            gh = dst_h - by;
        }
        gh = (sf.y_off + sf.size as i32).min(gh);
        if gw <= 0 || gh <= 0 {
            return;
        }

        let fg = gs.text_fg;
        for row in 0..gh {
            let sy = (gy + row) as usize;
            if sy >= g.height {
                break;
            }
            for col in 0..gw {
                let sx = (gx + col) as usize;
                if sx >= g.width {
                    break;
                }
                // C's indexed blit paints any non-zero coverage
                // (`glyph_blit_indexed`: `if (*src_p != 0)`) because
                // Solid-rendered glyphs are mono and carry no partial
                // coverage. fontdue's antialiased coverage approximates
                // the mono raster by thresholding at [`MONO_COVERAGE`].
                if g.coverage[sy * g.width + sx] >= MONO_COVERAGE {
                    gs.set_index(i, bx + gx as i32 + col, by + gy as i32 + row, fg);
                }
            }
        }
    }
}

fn be16(bytes: &[u8], off: usize) -> Result<u16, String> {
    bytes
        .get(off..off + 2)
        .map(|s| u16::from_be_bytes(s.try_into().unwrap()))
        .ok_or_else(|| format!("ttc: truncated read at {:#x}", off))
}

fn be32(bytes: &[u8], off: usize) -> Result<u32, String> {
    bytes
        .get(off..off + 4)
        .map(|s| u32::from_be_bytes(s.try_into().unwrap()))
        .ok_or_else(|| format!("ttc: truncated read at {:#x}", off))
}

/// Extract one face of a TrueType Collection (`ttcf`) as a standalone
/// font.
///
/// C reads collections through FreeType; `fontdue` cannot, so the port
/// extracts the face itself. Table offsets inside a `ttcf` are absolute
/// file offsets: the face's sfnt header and table directory are copied
/// verbatim (checksums stay valid) and each table's bytes are re-laid-out
/// after the directory with the record offset rewritten.
pub fn extract_ttc_face(bytes: &[u8], index: u32) -> Result<Vec<u8>, String> {
    let err = |m: String| format!("ttc: {}", m);
    if !bytes.starts_with(b"ttcf") {
        return Err(err("not a ttcf collection".to_string()));
    }
    let num = be32(bytes, 8).map_err(err)?;
    let index = index as usize;
    if index >= num as usize {
        return Err(err(format!("face {} of {}", index, num)));
    }
    let face = be32(bytes, 12 + 4 * index).map_err(err)? as usize;
    let nt = be16(bytes, face + 4).map_err(err)? as usize;
    let dir_end = face
        .checked_add(12 + 16 * nt)
        .ok_or_else(|| err("face overflows file".to_string()))?;
    if dir_end > bytes.len() {
        return Err(err("truncated face directory".to_string()));
    }
    let mut out = Vec::with_capacity(dir_end + 64);
    out.extend_from_slice(&bytes[face..dir_end]);
    let mut pos = (12 + 16 * nt) as u32;
    for j in 0..nt {
        let r = face + 12 + 16 * j;
        let off = be32(bytes, r + 8).map_err(err)? as usize;
        let len = be32(bytes, r + 12).map_err(err)? as usize;
        let end = off.checked_add(len).ok_or_else(|| err("table overflows file".to_string()))?;
        let src = bytes
            .get(off..end)
            .ok_or_else(|| err(format!("table {} out of range", j)))?;
        out.extend_from_slice(src);
        out[12 + 16 * j + 8..][..4].copy_from_slice(&pos.to_be_bytes());
        pos += len as u32;
    }
    Ok(out)
}

/// `sjis_char2unicode` in `nulib/src/utfsjis.c`: decode one Shift-JIS
/// character, returning its Unicode code point and the number of bytes
/// consumed. `None` means the input ended mid-character (the C code would
/// read the next byte of the string unconditionally).
pub fn sjis_char2unicode(bytes: &[u8]) -> Option<(u32, usize)> {
    let b1 = *bytes.first()?;
    if b1 <= 0x7F {
        return Some((b1 as u32, 1));
    }
    // Half-width katakana: computed inline, never hits the table.
    if (0xA0..=0xDF).contains(&b1) {
        return Some((0xFF60 + b1 as u32 - 0xA0, 1));
    }
    let b2 = *bytes.get(1)?;
    // Guard against invalid byte sequences (C consumes only 1 byte here).
    if b2 < 0x40 || b2 == 0x7F || b2 > 0xFC {
        return Some((b'?' as u32, 1));
    }
    // Table rows: leads 0x80-0x9F map to rows 0-31, leads 0xE0-0xFF to
    // rows 32-63. Leads 0xA0-0xDF never reach this point.
    let row = if b1 <= 0x9F {
        (b1 - 0x80) as usize
    } else {
        32 + (b1 - 0xE0) as usize
    };
    Some((s2u::S2U[row][(b2 - 0x40) as usize], 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT_BYTES: &[u8] = include_bytes!("../../../frontend/fonts/DotGothic16-Regular.ttf");
    const ENG_BYTES: &[u8] = include_bytes!("../../../frontend/fonts/Kosugi-Regular.ttf");

    fn library() -> FontLibrary {
        let mut fl = FontLibrary::new();
        fl.set_small_font(FONT_BYTES).expect("font parses");
        fl
    }

    #[test]
    fn sjis_ascii_and_katakana() {
        assert_eq!(sjis_char2unicode(b"A"), Some((b'A' as u32, 1)));
        // 0x83 0x61 = タ (U+30C2) in the nulib table.
        assert_eq!(sjis_char2unicode(&[0x83, 0x61]), Some((0x30C2, 2)));
        // Half-width katakana: 0xFF60 + 0xB1 - 0xA0 = 0xFF71.
        assert_eq!(sjis_char2unicode(&[0xB1]), Some((0xFF71, 1)));
        // Invalid trail byte: '?' consuming one byte.
        assert_eq!(sjis_char2unicode(&[0x83, 0x20]), Some((b'?' as u32, 1)));
        // Truncated lead byte.
        assert_eq!(sjis_char2unicode(&[0x83]), None);
    }

    #[test]
    fn set_size_selects_face_and_computes_y_off() {
        let mut fl = library();
        assert!(fl.set_size(16, false));
        let sf = fl.current.as_ref().unwrap();
        // The y_off must land 16px DotGothic glyphs inside a 16px line box.
        assert!(sf.ascent > 0);
        assert!(sf.y_off.abs() <= 4, "y_off {} out of range", sf.y_off);
        // A size with no registered face reports failure.
        let mut empty = FontLibrary::new();
        assert!(!empty.set_size(16, false));
    }

    #[test]
    fn eng_face_used_at_every_size() {
        // C's gfx_text_set_size: yuno_eng -> FONT_ENG regardless of size.
        let mut fl = library();
        fl.set_eng_font(ENG_BYTES).expect("eng font parses");
        assert!(fl.set_size(16, true));
        assert!(fl.set_size(32, true));
        // char_width answers at the current face's size.
        assert!(fl.char_width('A') > 0);
        // Without the eng face registered the flag still fails loudly.
        let mut no_eng = library();
        assert!(!no_eng.set_size(16, true));
        // C's font table is keyed by size alone: a cached size keeps its
        // face even if yuno_eng flips (C never flips mid-run).
        assert!(fl.set_size(16, true));
        let g1 = fl.glyph(0x30C2).unwrap();
        assert!(fl.set_size(16, false));
        let g2 = fl.glyph(0x30C2).unwrap();
        assert!(Rc::ptr_eq(&g1, &g2), "cached size reopened another face");
    }

    #[test]
    fn draw_glyph_writes_fg_indices() {
        let mut fl = library();
        fl.set_size(16, false);
        let mut gs = GraphicsState::default();
        gs.text_fg = 7;
        // A full-width katakana should cover a visible block of pixels.
        fl.draw_glyph(&mut gs, 0, 100, 100, 0x30C2);
        let count = gs.surfaces[0].pixels.iter().filter(|&&p| p == 7).count();
        assert!(count > 20, "only {} fg pixels drawn", count);
        // Drawing with no current font is a no-op, not a panic.
        let mut gs2 = GraphicsState::default();
        FontLibrary::new().draw_glyph(&mut gs2, 0, 0, 0, 0x30C2);
        assert_eq!(gs2.non_black_count(), 0);
    }

    #[test]
    fn draw_glyph_never_inks_left_of_pen() {
        // P07_1 dialogue artifact: a glyph with a negative left bearing (the
        // 'j' hook) inked left of the pen column, outside the script's
        // fill_bg text-clear rect, leaving a permanent speck.
        let mut fl = library();
        fl.set_size(16, false);
        let mut gs = GraphicsState::default();
        gs.text_fg = 7;
        let (x, y) = (200, 100);
        for ch in ['j' as u32, '"' as u32, ',' as u32, 0x30C2] {
            let mut gs = GraphicsState::default();
            gs.text_fg = 7;
            fl.draw_glyph(&mut gs, 0, x, y, ch);
            let w = gs.surfaces[0].width as i32;
            let left = gs.surfaces[0]
                .pixels
                .iter()
                .enumerate()
                .filter(|&(i, &p)| p == 7 && (i as i32) % w < x)
                .count();
            assert_eq!(left, 0, "glyph {ch:#x} inks {left}px left of pen");
        }
        // Sanity: the 'j' still draws something.
        fl.draw_glyph(&mut gs, 0, x, y, 'j' as u32);
        assert!(gs.surfaces[0].pixels.iter().any(|&p| p == 7));
    }

    #[test]
    fn glyph_cache_returns_same_pixels() {
        let mut fl = library();
        fl.set_size(16, false);
        let a = fl.glyph(0x30C2).unwrap();
        let b = fl.glyph(0x30C2).unwrap();
        assert!(Rc::ptr_eq(&a, &b));
    }

    /// A valid `ttcf` wrapping the given faces: each face is a copy of a
    /// single-face font with its table offsets rebased to the face's
    /// position in the collection (offsets inside a `ttcf` are absolute).
    fn synthetic_ttc(faces: &[&[u8]]) -> Vec<u8> {
        let n = faces.len();
        let mut offs = Vec::with_capacity(n);
        let mut cursor = 12 + 4 * n;
        for f in faces {
            offs.push(cursor);
            cursor += f.len();
        }
        let mut out = b"ttcf".to_vec();
        out.extend_from_slice(&0u32.to_be_bytes()); // version 1.0
        out.extend_from_slice(&(n as u32).to_be_bytes());
        for o in &offs {
            out.extend_from_slice(&(*o as u32).to_be_bytes());
        }
        for (k, f) in faces.iter().enumerate() {
            let nt = u16::from_be_bytes(f[4..6].try_into().unwrap()) as usize;
            let mut copy = f.to_vec();
            for j in 0..nt {
                let r = 12 + 16 * j;
                let off = u32::from_be_bytes(copy[r + 8..r + 12].try_into().unwrap());
                copy[r + 8..r + 12].copy_from_slice(&(off + offs[k] as u32).to_be_bytes());
            }
            out.extend_from_slice(&copy);
        }
        out
    }

    #[test]
    fn ttc_extraction_matches_single_face_parse() {
        let ttc = synthetic_ttc(&[FONT_BYTES]);
        let face = extract_ttc_face(&ttc, 0).expect("extract");
        assert!(extract_ttc_face(&ttc, 1).is_err(), "face 1 of a 1-face ttc");
        let a = Font::from_bytes(face, FontSettings::default()).expect("parse extracted");
        let b = Font::from_bytes(FONT_BYTES, FontSettings::default()).expect("parse original");
        let (m1, c1) = a.rasterize('A', 16.0);
        let (m2, c2) = b.rasterize('A', 16.0);
        assert_eq!(m1.xmin, m2.xmin);
        assert_eq!(m1.width, m2.width);
        assert_eq!(c1, c2);
    }

    #[test]
    fn eng_font_accepts_ttc_collection() {
        // set_eng_font extracts face 1 of a collection (C's msgothic.ttc
        // pairing) instead of rejecting the bytes.
        let mut fl = library();
        let ttc = synthetic_ttc(&[FONT_BYTES, FONT_BYTES]);
        assert!(fl.set_eng_font(&ttc).is_ok());
        assert!(fl.set_size(16, true));
        assert!(fl.char_width('A') > 0);
    }
}