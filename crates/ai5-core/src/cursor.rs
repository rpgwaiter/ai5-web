// Cursor images from the engine executable's PE resources.
//
// Ported from `src/cursor.c` in ai5-sdl2: `cursor_init` walks the PE headers
// of the engine executable (AI5WIN.EXE), expands its sections into a flat
// image, and parses the resource directory tree; `read_cursors` resolves the
// `group_cursor`/`CURSOR` resources into bitmaps via `read_group_cursor` and
// `read_cursor`. C hands the bitmaps to SDL as hardware cursors; the port has
// no OS cursor, so the `cursor_extract` example pre-extracts them to PNGs and
// the frontend applies them as CSS cursors (docs/mes-format.md §7).

/// One decoded cursor image.
pub struct CursorImage {
    pub width: u32,
    pub height: u32,
    pub hotspot_x: u16,
    pub hotspot_y: u16,
    /// Top-down RGBA8 pixels; alpha is 0 (transparent) or 255.
    pub pixels: Vec<u8>,
}

/// Cursor extraction error. Like C's `WARNING` + skip paths, the caller
/// decides how to report; extraction itself never panics on bad input.
#[derive(Debug, Clone)]
pub struct CursorError {
    pub message: String,
}

impl CursorError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for CursorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for CursorError {}

type Cur<T> = Result<T, CursorError>;

// C quirk: `cursor.c` defines IMAGE_SCN_CNT_UNINITIALIZED_DATA as 0x80, not
// the standard 0x08000000 (src/cursor.c:38). Ported verbatim.
const IMAGE_SCN_CNT_UNINITIALIZED_DATA: u32 = 0x80;

// Node of the resource directory tree (C `struct resource`). Directory nodes
// have children; data leaves carry the (RVA, size) of the payload.
struct Resource {
    id: u32,
    children: Vec<Resource>,
    leaf: Option<(usize, usize)>,
}

fn u16_at(b: &[u8], off: usize) -> Cur<u16> {
    let end = off.checked_add(2).ok_or_else(|| CursorError::new("offset overflow"))?;
    if end > b.len() {
        return Err(CursorError::new("truncated executable"));
    }
    Ok(u16::from_le_bytes([b[off], b[off + 1]]))
}

fn u32_at(b: &[u8], off: usize) -> Cur<u32> {
    let end = off.checked_add(4).ok_or_else(|| CursorError::new("offset overflow"))?;
    if end > b.len() {
        return Err(CursorError::new("truncated executable"));
    }
    Ok(u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]))
}

// Ported from `read_resource_table`/`read_resources` in `src/cursor.c`.
// Directory entries with the high bit set point at sub-tables (relative to
// `res_base`); otherwise the payload is a `res_data_entry` (RVA + size).
// C recurses without a depth limit; the port bounds it so a malformed file
// cannot blow the wasm stack.
fn read_resource_table(image: &[u8], off: usize, res_base: usize, depth: u32) -> Cur<Resource> {
    if depth > 32 {
        return Err(CursorError::new("resource tree too deep"));
    }
    // res_dir_table: 16 bytes; named/id entry counts at +12/+14.
    if off.checked_add(16).map_or(true, |e| e > image.len()) {
        return Err(CursorError::new("truncated resource directory"));
    }
    let named = u16_at(image, off + 12)?;
    let by_id = u16_at(image, off + 14)?;
    let n = usize::try_from(named).unwrap_or(0) + usize::try_from(by_id).unwrap_or(0);
    let entries = off
        .checked_add(16)
        .and_then(|e| e.checked_add(n.checked_mul(8)?))
        .ok_or_else(|| CursorError::new("truncated resource directory"))?;
    if entries > image.len() {
        return Err(CursorError::new("truncated resource directory"));
    }
    let mut children = Vec::with_capacity(n);
    for i in 0..n {
        let e = off + 16 + i * 8;
        let id = u32_at(image, e)?;
        let val = u32_at(image, e + 4)?;
        if val & 0x8000_0000 != 0 {
            let sub = read_resource_table(image, res_base + (val & 0x7fff_ffff) as usize, res_base, depth + 1)?;
            children.push(Resource { id, children: sub.children, leaf: None });
        } else {
            // res_data_entry: offset_to_data (RVA) + size.
            let d = res_base.checked_add(val as usize).ok_or_else(|| CursorError::new("offset overflow"))?;
            let addr = u32_at(image, d)?;
            let size = u32_at(image, d + 4)?;
            children.push(Resource { id, children: Vec::new(), leaf: Some((addr as usize, size as usize)) });
        }
    }
    Ok(Resource { id: 0, children, leaf: None })
}

// Ported from `read_cursor_data` + `load_bmp_8bpp`/`load_monochrome_cursor`
// in `src/cursor.c`. `cursor_data` is hotspot (2×u16), a 40-byte
// BITMAPINFOHEADER, the palette, then the XOR and AND masks. The stored
// height counts both mask planes (icon convention), so the image is
// width × height/2 and the masks are bottom-up.
fn read_cursor_image(image: &[u8], addr: usize) -> Cur<CursorImage> {
    // hotspot_x, hotspot_y, then bitmap_info at +4.
    let hx = u16_at(image, addr)?;
    let hy = u16_at(image, addr + 2)?;
    let b = addr + 4;
    let width = u32_at(image, b + 4)?;
    let height = u32_at(image, b + 8)?;
    let planes = u16_at(image, b + 12)?;
    let bpp = u16_at(image, b + 14)?;
    let compression = u32_at(image, b + 16)?;
    let size_image = u32_at(image, b + 20)?;
    let colors_used = u32_at(image, b + 32)?;
    // C:440-448 — only simple monochrome bitmaps are supported.
    if planes != 1 || (bpp != 1 && bpp != 8) || compression != 0
        || !(colors_used == 0 || colors_used == 2 || colors_used == 256) {
        return Err(CursorError::new("unsupported cursor bitmap format"));
    }
    let nr_colors = colors_used.max(2) as usize;
    // Palette entries are BGRA-U bytes (C `color_map`); the header is 40 bytes.
    let pal = b + 40;
    let xor_at = pal.checked_add(4 * nr_colors).ok_or_else(|| CursorError::new("offset overflow"))?;
    let xor_len = if bpp == 8 {
        (width as usize).checked_mul(height as usize / 2).ok_or_else(|| CursorError::new("offset overflow"))?
    } else {
        (size_image / 2) as usize
    };
    let and_at = xor_at.checked_add(xor_len).ok_or_else(|| CursorError::new("offset overflow"))?;
    let rows = height as usize / 2;
    let w = width as usize;

    let mut pixels = vec![0u8; w * rows * 4]; // alpha 0 = transparent
    if bpp == 8 {
        // load_bmp_8bpp: indexed pixels + 1-bit AND mask, both bottom-up.
        // C indexes the palette with the raw pixel byte; entries past
        // `colors_used` are uninitialised stack there — port reads them as
        // black instead of UB.
        for r in 0..rows {
            let src = rows - 1 - r;
            for col in 0..w {
                let idx = image.get(xor_at + src * w + col).copied().unwrap_or(0) as usize;
                let (rr, gg, bb_) = if idx < nr_colors {
                    let p = pal + idx * 4;
                    (image.get(p + 2).copied().unwrap_or(0),
                     image.get(p + 1).copied().unwrap_or(0),
                     image.get(p).copied().unwrap_or(0))
                } else {
                    (0, 0, 0)
                };
                let mask_byte = image.get(and_at + src * (w / 8) + col / 8).copied().unwrap_or(0);
                let bit = 0x80 >> (col % 8);
                let alpha = if mask_byte & bit != 0 { 0 } else { 255 };
                let o = (r * w + col) * 4;
                pixels[o] = rr;
                pixels[o + 1] = gg;
                pixels[o + 2] = bb_;
                pixels[o + 3] = alpha;
            }
        }
    } else {
        // load_monochrome_cursor: XOR/AND masks, 4-byte-aligned rows. The
        // palette is ignored — C hard-codes black/white via the SDL data bit.
        let stride = (w / 8 + usize::from(w % 8 != 0) + 3) & !3;
        for r in 0..rows {
            let src = rows - 1 - r;
            for byte_col in 0..(w / 8) {
                let xb = image.get(xor_at + src * stride + byte_col).copied().unwrap_or(0);
                let ab = image.get(and_at + src * stride + byte_col).copied().unwrap_or(0);
                for bit in 0..8 {
                    let col = byte_col * 8 + bit;
                    if col >= w {
                        break;
                    }
                    let shift = 7 - bit;
                    let xor = (xb >> shift) & 1;
                    let and = (ab >> shift) & 1;
                    let o = (r * w + col) * 4;
                    // and=1 transparent; and=0,xor=0 black; else white.
                    let (v, a) = if and != 0 {
                        (0, 0)
                    } else if xor == 0 {
                        (0, 255)
                    } else {
                        (255, 255)
                    };
                    pixels[o] = v;
                    pixels[o + 1] = v;
                    pixels[o + 2] = v;
                    pixels[o + 3] = a;
                }
            }
        }
    }
    Ok(CursorImage {
        width,
        height: rows as u32,
        hotspot_x: hx,
        hotspot_y: hy,
        pixels,
    })
}

// Ported from `read_group_cursor` in `src/cursor.c`: the group entry's data
// is a cursor_dir header (reserved/type/count) followed by cursor_dir_entry
// records; only the first entry's `res_id` is used (C warns and ignores the
// rest). `res_id` sits at offset 12 within the packed entry.
fn group_cursor_res_id(image: &[u8], addr: usize) -> Cur<u16> {
    let count = u16_at(image, addr + 4)?;
    if count < 1 {
        return Err(CursorError::new("group_cursor directory contains no entries"));
    }
    // skip cursor_dir (6 bytes) + offsetof(cursor_dir_entry, res_id) (12).
    u16_at(image, addr + 6 + 12)
}

/// Extract every cursor image from an engine executable (AI5WIN.EXE).
///
/// Returns one slot per `group_cursor` entry, in order — C's `cursors[]`
/// array, which the game indexes via `System.Cursor.function[4]`
/// (`cursor_load(param * 2, 2, NULL)` in `src/classics.c`). A slot is `None`
/// where C would log a WARNING and leave the entry NULL (bad shape, missing
/// resource, unsupported bitmap). Ported from `cursor_init` + `read_cursors`
/// in `src/cursor.c`; C's `nr_cursors` bounds check in `cursor_load` is not
/// reproducible here and is enforced by the frontend instead (docs §7).
pub fn extract_cursors(exe: &[u8]) -> Result<Vec<Option<CursorImage>>, CursorError> {
    // cursor_init:863 — DOS header, e_lfanew at offset 60.
    if exe.len() < 64 || &exe[..2] != b"MZ" {
        return Err(CursorError::new("not a DOS/PE executable"));
    }
    let lfanew = u32_at(exe, 60)? as usize;
    // cursor_init:871 — "PE\0\0" signature (0x4550 little-endian).
    if u32_at(exe, lfanew)? != 0x4550 {
        return Err(CursorError::new("bad PE signature"));
    }
    // read_pe_header:297 — COFF at +4: section count, optional-header size.
    let nr_sections = u16_at(exe, lfanew + 4 + 2)?;
    let opt_size = u16_at(exe, lfanew + 4 + 16)?;
    let opt = lfanew + 4 + 20;
    // optional_header.data_directory[DIRECTORY_ENTRY_RESOURCE] at opt+96+16.
    let res_vaddr = u32_at(exe, opt + 96 + 16)? as usize;
    let res_size = u32_at(exe, opt + 96 + 20)? as usize;

    // Section headers follow the optional header (40 bytes each).
    let secs = opt.checked_add(opt_size as usize).ok_or_else(|| CursorError::new("offset overflow"))?;
    let need = secs.checked_add(nr_sections as usize * 40).ok_or_else(|| CursorError::new("offset overflow"))?;
    if need > exe.len() {
        return Err(CursorError::new("truncated section headers"));
    }

    // cursor_init:882 — the expanded image must cover the whole file.
    let mut vma_size: usize = 0;
    for i in 0..nr_sections as usize {
        let s = secs + i * 40;
        let virt = u32_at(exe, s + 12)? as usize;
        let size = u32_at(exe, s + 16)? as usize;
        vma_size = vma_size.max(virt.checked_add(size).ok_or_else(|| CursorError::new("offset overflow"))?);
    }
    if vma_size < exe.len() {
        return Err(CursorError::new("sections do not cover the file"));
    }

    // cursor_init:892 — expand sections into a flat image at their virtual
    // addresses (reverse order, like C's memmove loop); uninitialized
    // sections stay zero. C bounds raw reads against the expanded size and
    // reads realloc'd garbage past EOF; the port errors instead.
    let mut image = vec![0u8; vma_size];
    for i in (0..nr_sections as usize).rev() {
        let s = secs + i * 40;
        let virt = u32_at(exe, s + 12)? as usize;
        let size = u32_at(exe, s + 16)? as usize;
        let raw = u32_at(exe, s + 20)? as usize;
        let chars = u32_at(exe, s + 36)?;
        if chars & IMAGE_SCN_CNT_UNINITIALIZED_DATA != 0 {
            continue;
        }
        if virt.checked_add(size).map_or(false, |e| e > image.len()) {
            return Err(CursorError::new("section exceeds image size"));
        }
        if raw.checked_add(size).map_or(true, |e| e > exe.len()) {
            return Err(CursorError::new("section raw data beyond file"));
        }
        if virt != raw {
            image[virt..virt + size].copy_from_slice(&exe[raw..raw + size]);
        }
    }

    // cursor_init:906 — the resource directory must fit in the image.
    if res_vaddr.checked_add(res_size).map_or(true, |e| e > image.len()) {
        return Err(CursorError::new("resource directory beyond image"));
    }
    let root = read_resource_table(&image, res_vaddr, res_vaddr, 0)?;

    // read_cursors:747 — type 1 = CURSOR, 12 = GROUP_CURSOR (icons 3/14 are
    // not needed for cursor extraction).
    let cursor_node = root.children.iter().find(|c| c.id == 1)
        .ok_or_else(|| CursorError::new("No cursors found in executable"))?;
    let group_node = root.children.iter().find(|c| c.id == 12)
        .ok_or_else(|| CursorError::new("No group_cursor found in executable"))?;

    let mut out = Vec::with_capacity(group_node.children.len());
    for child in &group_node.children {
        // C:766 — each group child is a language dir with exactly one leaf.
        let leaf = match child.children.as_slice() {
            [only] if only.leaf.is_some() => only.leaf,
            _ => {
                out.push(None);
                continue;
            }
        };
        let res_id = match group_cursor_res_id(&image, leaf.unwrap().0) {
            Ok(id) => id,
            Err(_) => {
                out.push(None);
                continue;
            }
        };
        // C:776 — the CURSOR node's children are matched by id directly
        // (AI5WIN.EXE's tree is flat here); last valid match wins.
        let mut cur_leaf = None;
        for cc in &cursor_node.children {
            if cc.id == u32::from(res_id) {
                match cc.children.as_slice() {
                    [only] if only.leaf.is_some() => cur_leaf = only.leaf,
                    _ => {}
                }
            }
        }
        match cur_leaf {
            Some((a, _)) => match read_cursor_image(&image, a) {
                Ok(ci) => out.push(Some(ci)),
                Err(_) => out.push(None),
            },
            None => out.push(None),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PE: usize = 0x40;
    const RAW: usize = 0x200; // section raw data offset
    const VIRT: usize = 0x1000; // section virtual address

    // Write `bytes` into the section at image virtual address `virt`.
    fn put(exe: &mut Vec<u8>, virt: usize, bytes: &[u8]) {
        let o = RAW + (virt - VIRT);
        exe[o..o + bytes.len()].copy_from_slice(bytes);
    }

    // Build a minimal PE with one flat CURSOR directory (ids directly under
    // the type node, each with a language leaf — the layout C's read_cursors
    // lookup expects) and one 8x8 monochrome group_cursor entry: stored row 0
    // (the output bottom row) has XOR bits 7 and 4 set, stored row 7 (the
    // output top row) has its AND mask fully set.
    fn synthetic_exe() -> Vec<u8> {
        let mut exe = vec![0u8; RAW + 0x400];
        exe[..2].copy_from_slice(b"MZ");
        exe[60..64].copy_from_slice(&(PE as u32).to_le_bytes());
        exe[PE..PE + 4].copy_from_slice(b"PE\0\0");
        exe[PE + 6..PE + 8].copy_from_slice(&1u16.to_le_bytes()); // sections
        exe[PE + 20..PE + 22].copy_from_slice(&224u16.to_le_bytes()); // opt size
        // data_directory[2]: resource dir at VIRT, size 0x400.
        exe[PE + 24 + 112..PE + 24 + 116].copy_from_slice(&(VIRT as u32).to_le_bytes());
        exe[PE + 24 + 116..PE + 24 + 120].copy_from_slice(&0x400u32.to_le_bytes());
        // One section: .rsrc, virt VIRT, raw RAW, size 0x400, initialised.
        let s = PE + 24 + 224;
        exe[s..s + 8].copy_from_slice(b".rsrc\0\0\0");
        exe[s + 12..s + 16].copy_from_slice(&(VIRT as u32).to_le_bytes());
        exe[s + 16..s + 20].copy_from_slice(&0x400u32.to_le_bytes());
        exe[s + 20..s + 24].copy_from_slice(&(RAW as u32).to_le_bytes());
        exe[s + 36..s + 40].copy_from_slice(&0x4000_0040u32.to_le_bytes());

        // Root dir: two id entries (1=CURSOR, 12=GROUP_CURSOR), sub-table
        // flags; directory entry offsets are res_base-relative.
        let mut root = vec![0u8; 16 + 16];
        root[14..16].copy_from_slice(&2u16.to_le_bytes()); // by-id count
        root[16..20].copy_from_slice(&1u32.to_le_bytes()); // CURSOR id
        root[20..24].copy_from_slice(&0x8000_0040u32.to_le_bytes());
        root[24..28].copy_from_slice(&12u32.to_le_bytes()); // GROUP_CURSOR id
        root[28..32].copy_from_slice(&0x8000_0080u32.to_le_bytes());
        put(&mut exe, VIRT + 0x00, &root);
        // CURSOR dir: one id entry (100) -> lang dir -> data leaf.
        let mut cdir = vec![0u8; 16 + 8];
        cdir[14..16].copy_from_slice(&1u16.to_le_bytes());
        cdir[16..20].copy_from_slice(&100u32.to_le_bytes());
        cdir[20..24].copy_from_slice(&0x8000_00A0u32.to_le_bytes());
        put(&mut exe, VIRT + 0x40, &cdir);
        let mut lang = vec![0u8; 16 + 8];
        lang[14..16].copy_from_slice(&1u16.to_le_bytes());
        lang[16..20].copy_from_slice(&0u32.to_le_bytes()); // id 0
        lang[20..24].copy_from_slice(&0x140u32.to_le_bytes()); // data entry, res_base-relative
        put(&mut exe, VIRT + 0xA0, &lang);
        // res_data_entry: offset_to_data is an absolute RVA into the image.
        let mut dent = vec![0u8; 8];
        dent[0..4].copy_from_slice(&((VIRT + 0x200) as u32).to_le_bytes());
        dent[4..8].copy_from_slice(&0x80u32.to_le_bytes()); // size
        put(&mut exe, VIRT + 0x140, &dent);
        // GROUP_CURSOR dir: one lang entry -> its data leaf.
        let mut gdir = vec![0u8; 16 + 8];
        gdir[14..16].copy_from_slice(&1u16.to_le_bytes());
        gdir[16..20].copy_from_slice(&0u32.to_le_bytes());
        gdir[20..24].copy_from_slice(&0x8000_00C0u32.to_le_bytes());
        put(&mut exe, VIRT + 0x80, &gdir);
        let mut glang = vec![0u8; 16 + 8];
        glang[14..16].copy_from_slice(&1u16.to_le_bytes());
        glang[16..20].copy_from_slice(&0u32.to_le_bytes());
        glang[20..24].copy_from_slice(&0x160u32.to_le_bytes()); // data entry
        put(&mut exe, VIRT + 0xC0, &glang);
        let mut dent2 = vec![0u8; 8];
        dent2[0..4].copy_from_slice(&((VIRT + 0x100) as u32).to_le_bytes());
        dent2[4..8].copy_from_slice(&20u32.to_le_bytes());
        put(&mut exe, VIRT + 0x160, &dent2);
        // group data: cursor_dir {reserved, type=1, count=1} + entry
        // {w=8, h=16 (stored doubled), planes=1, bpp=1, size_image=64, res_id=100}.
        let mut gdata = vec![0u8; 6 + 14];
        gdata[4..6].copy_from_slice(&1u16.to_le_bytes()); // count
        gdata[6..8].copy_from_slice(&8u16.to_le_bytes()); // width
        gdata[8..10].copy_from_slice(&16u16.to_le_bytes()); // height (doubled)
        gdata[10..12].copy_from_slice(&1u16.to_le_bytes()); // planes
        gdata[12..14].copy_from_slice(&1u16.to_le_bytes()); // bpp
        gdata[14..18].copy_from_slice(&64u32.to_le_bytes()); // size_image
        gdata[18..20].copy_from_slice(&100u16.to_le_bytes()); // res_id
        put(&mut exe, VIRT + 0x100, &gdata);
        // Cursor data: hotspot (1,2), 8x16 stored (8 rows), bpp 1. Masks are
        // 4-byte-strided, 32 bytes each (size_image/2); palette is unused for
        // monochrome (C hard-codes black/white).
        let mut cdata = vec![0u8; 4 + 40 + 8 + 32 + 32];
        cdata[0..2].copy_from_slice(&1u16.to_le_bytes()); // hotspot_x
        cdata[2..4].copy_from_slice(&2u16.to_le_bytes()); // hotspot_y
        let b = 4;
        cdata[b..b + 4].copy_from_slice(&40u32.to_le_bytes()); // bmi size
        cdata[b + 4..b + 8].copy_from_slice(&8u32.to_le_bytes()); // width
        cdata[b + 8..b + 12].copy_from_slice(&16u32.to_le_bytes()); // height
        cdata[b + 12..b + 14].copy_from_slice(&1u16.to_le_bytes()); // planes
        cdata[b + 14..b + 16].copy_from_slice(&1u16.to_le_bytes()); // bpp
        cdata[b + 20..b + 24].copy_from_slice(&64u32.to_le_bytes()); // size_image
        cdata[b + 32..b + 36].copy_from_slice(&2u32.to_le_bytes()); // colors_used
        // XOR stored row 0: bits 7 and 4 -> px0 white, px3 white, rest black.
        let xor_at = 4 + 40 + 8;
        cdata[xor_at] = 0b1001_0000;
        // AND stored row 7: fully set -> output top row transparent.
        let and_at = xor_at + 32;
        cdata[and_at + 7 * 4] = 0xFF;
        put(&mut exe, VIRT + 0x200, &cdata);
        exe
    }

    #[test]
    fn extract_synthetic_monochrome_cursor() {
        let exe = synthetic_exe();
        let cursors = extract_cursors(&exe).expect("extraction failed");
        assert_eq!(cursors.len(), 1, "one group_cursor entry");
        let cur = cursors[0].as_ref().expect("cursor decoded");
        assert_eq!((cur.width, cur.height), (8, 8));
        assert_eq!((cur.hotspot_x, cur.hotspot_y), (1, 2));
        // Top row = stored row 7, AND mask set -> fully transparent.
        assert_eq!(&cur.pixels[..32], &[0u8; 32]);
        // Bottom row = stored row 0: xor 0b1001_0000, and clear ->
        // white, black, black, white, black, black, black, black (opaque).
        let bottom = &cur.pixels[cur.pixels.len() - 32..];
        let white = [255, 255, 255, 255];
        let black = [0, 0, 0, 255];
        assert_eq!(&bottom[0..4], &white);
        assert_eq!(&bottom[4..8], &black);
        assert_eq!(&bottom[8..12], &black);
        assert_eq!(&bottom[12..16], &white);
        assert_eq!(&bottom[16..32], &[0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255]);
        // A middle row is all-zero masks -> black opaque (and=0, xor=0).
        assert_eq!(&cur.pixels[32..36], &black);
    }

    #[test]
    fn extract_rejects_non_pe() {
        assert!(extract_cursors(b"not an executable at all").is_err());
    }

    // Real AI5WIN.EXE when the game files are present.
    #[test]
    fn extract_real_ai5win() {
        let dir = match std::env::var("YUNO_GAME_DIR") {
            Ok(d) => d,
            Err(_) => return,
        };
        let path = std::path::Path::new(&dir).join("AI5WIN.EXE");
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(_) => return,
        };
        let cursors = extract_cursors(&bytes).expect("AI5WIN.EXE cursor extraction");
        assert!(!cursors.is_empty(), "AI5WIN.EXE should have cursors");
        for (i, c) in cursors.iter().enumerate() {
            match c {
                Some(c) => println!("cursor {}: {}x{} hotspot ({},{})", i, c.width, c.height, c.hotspot_x, c.hotspot_y),
                None => println!("cursor {}: (undecoded, C would warn)", i),
            }
        }
        assert!(cursors.iter().any(|c| c.is_some()), "at least one cursor decodes");
    }
}