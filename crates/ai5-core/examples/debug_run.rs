//! Debug runner: execute a MES script, optionally feed it a scripted key
//! sequence, and dump the final framebuffer to a PNG plus a state snapshot.
//!
//! ```text
//! YUNO_GAME_DIR="$PWD/Games/YUNO" cargo run -p ai5-core --example debug_run -- \
//!     START.MES --keys '\r' --out /tmp/start.png
//! ```
//!
//! `--eng` runs the English TLWiki build: z* archives, `yuno_eng` set, and
//! Kosugi registered as the ENG face (the same wiring the page does).
//!
//! Keys use the same mapping as `run_script`: Enter -> ACTIVATE, q/Esc ->
//! CANCEL, w/a/s/d -> up/left/down/right, l -> L, anything else -> SPACE.
//! Backslash escapes are honoured in `--keys` (`\n`, `\r`, `\e`, `\\`).

use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

use ai5_core::{graphics, input, Archive, Compression, GameFiles, Vm};

/// Game files read from a directory of original YU-NO data.
struct DirFiles {
    dir: PathBuf,
    mes: Archive<File>,
    data: Archive<File>,
    bg: Archive<File>,
}

impl DirFiles {
    fn open(dir: PathBuf, eng: bool) -> Result<Self, String> {
        let open = |name: &str| -> Result<Archive<File>, String> {
            let f = File::open(dir.join(name)).map_err(|e| format!("{}: {}", name, e))?;
            Archive::open(f).map_err(|e| format!("{}: {}", name, e))
        };
        let (mes, data, bg) = if eng {
            ("zMES.ARC", "zDATA.ARC", "zBG.ARC")
        } else {
            ("MES.ARC", "DATA.ARC", "BG.ARC")
        };
        Ok(Self {
            mes: open(mes)?,
            data: open(data)?,
            bg: open(bg)?,
            dir,
        })
    }
}

fn entry(arc: &mut Archive<File>, name: &str, compression: Compression) -> Option<Vec<u8>> {
    arc.read_by_name(&name.to_ascii_uppercase(), compression).ok()
}

impl GameFiles for DirFiles {
    fn mes(&mut self, name: &str) -> Option<Vec<u8>> {
        entry(&mut self.mes, name, Compression::Lzss)
    }
    fn data(&mut self, name: &str) -> Option<Vec<u8>> {
        entry(&mut self.data, name, Compression::Lzss)
    }
    fn cg(&mut self, name: &str) -> Option<Vec<u8>> {
        entry(&mut self.bg, name, Compression::Raw)
    }
    fn save(&mut self, name: &str) -> Option<Vec<u8>> {
        std::fs::read(self.dir.join(name.to_ascii_uppercase())).ok()
    }
}

// ------------------------------------------------------------- minimal PNG

/// CRC-32 (IEEE 802.3, reflected polynomial) table used by PNG chunks.
fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    for i in 0..256u32 {
        let mut c = i;
        for _ in 0..8 {
            if c & 1 != 0 {
                c = 0xEDB8_8320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
        }
        table[i as usize] = c;
    }
    table
}

fn crc32(table: &[u32; 256], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

/// Adler-32 of the uncompressed IDAT payload.
fn adler32(data: &[u8]) -> u32 {
    const BASE: u32 = 65521;
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + byte as u32) % BASE;
        b = (b + a) % BASE;
    }
    (b << 16) | a
}

/// Wrap raw bytes in a zlib stream using *stored* (uncompressed) deflate
/// blocks. Valid PNG input, no dependencies, and fast enough for a 640x400
/// framebuffer.
fn zlib_stored(raw: &[u8]) -> Vec<u8> {
    const MAX_BLOCK: usize = 65535;
    let mut out = Vec::with_capacity(raw.len() + 32 + raw.len() / MAX_BLOCK * 5);
    // zlib header: deflate, 32K window, no dictionary, header check bit set.
    out.push(0x78);
    out.push(0x01);
    if raw.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    } else {
        let mut offset = 0usize;
        while offset < raw.len() {
            let len = (raw.len() - offset).min(MAX_BLOCK);
            let last = offset + len >= raw.len();
            out.push(if last { 0x01 } else { 0x00 }); // BFINAL + BTYPE=00
            let nlen = (len as u16) ^ 0xFFFF;
            out.extend_from_slice(&(len as u16).to_le_bytes());
            out.extend_from_slice(&nlen.to_le_bytes());
            out.extend_from_slice(&raw[offset..offset + len]);
            offset += len;
        }
    }
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

fn write_chunk(file: &mut File, typ: &[u8; 4], data: &[u8], table: &[u32; 256]) -> std::io::Result<()> {
    file.write_all(&(data.len() as u32).to_be_bytes())?;
    file.write_all(typ)?;
    file.write_all(data)?;
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(typ);
    crc_input.extend_from_slice(data);
    file.write_all(&crc32(table, &crc_input).to_be_bytes())?;
    Ok(())
}

/// Write the engine framebuffer (640x400, `0xAARRGGBB` pixels) as an 8-bit
/// RGB PNG.
fn write_png(path: &str, pixels: &[u32]) -> std::io::Result<()> {
    let w = graphics::SURFACE_SIZES[0].0 as usize;
    let h = graphics::SURFACE_SIZES[0].1 as usize;
    let mut raw = Vec::with_capacity(h * (1 + w * 3));
    for y in 0..h {
        raw.push(0u8); // scanline filter: None
        for x in 0..w {
            let p = pixels[y * w + x];
            raw.push(((p >> 16) & 0xFF) as u8); // R
            raw.push(((p >> 8) & 0xFF) as u8); // G
            raw.push((p & 0xFF) as u8); // B
        }
    }
    let mut file = File::create(path)?;
    file.write_all(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])?;
    let table = crc_table();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(2); // colour type: truecolor RGB
    ihdr.push(0); // compression: deflate
    ihdr.push(0); // filter: adaptive (per scanline we used None)
    ihdr.push(0); // interlace: none
    write_chunk(&mut file, b"IHDR", &ihdr, &table)?;
    write_chunk(&mut file, b"IDAT", &zlib_stored(&raw), &table)?;
    write_chunk(&mut file, b"IEND", b"", &table)?;
    Ok(())
}

// ------------------------------------------------------------- input mapping

/// Expand backslash escapes in a `--keys` argument.
fn unescape_keys(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut it = s.as_bytes().iter().copied().peekable();
    while let Some(b) = it.next() {
        if b == b'\\' {
            match it.next() {
                Some(b'n') => out.push(b'\n'),
                Some(b'r') => out.push(b'\r'),
                Some(b'e') => out.push(0x1b),
                Some(other) => out.push(other),
                None => out.push(b'\\'),
            }
        } else {
            out.push(b);
        }
    }
    out
}

/// Map one key byte to an input event type (same table as `run_script`).
fn map_key(b: u8) -> u32 {
    match b {
        b'\n' | b'\r' => input::ACTIVATE,
        b'q' | 0x1b => input::CANCEL,
        b'w' => input::UP,
        b'a' => input::LEFT,
        b's' => input::DOWN,
        b'd' => input::RIGHT,
        b'l' => input::L,
        _ => input::SPACE,
    }
}

fn main() {
    let dir = std::env::var_os("YUNO_GAME_DIR").expect("set YUNO_GAME_DIR to the game directory");
    let args: Vec<String> = std::env::args().collect();
    let script = args.get(1).cloned().unwrap_or_else(|| "START.MES".to_string());
    let mut out_path: Option<String> = None;
    let mut keys = String::new();
    let mut eng = false;
    let mut i = 2usize;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                out_path = args.get(i + 1).cloned();
                i += 2;
            }
            "--keys" => {
                keys = args.get(i + 1).cloned().unwrap_or_default();
                i += 2;
            }
            "--eng" => {
                eng = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    let out_path = out_path.unwrap_or_else(|| format!("{}.png", script.to_lowercase()));

    let files = DirFiles::open(PathBuf::from(&dir), eng).expect("open game archives");
    let mut vm = Vm::new(Box::new(files));
    if eng {
        vm.yuno_eng = true;
        // C's gfx_text_init pairs the ENG build with msgothic.ttc face 1
        // (MS PGothic); the game directory carries the user's copy. The
        // OFL face is the fallback when the collection is absent.
        let bytes = std::fs::read(std::path::Path::new(&dir).join("msgothic.ttc"))
            .or_else(|_| std::fs::read("frontend/fonts/Kosugi-Regular.ttf"))
            .expect("eng font: msgothic.ttc or Kosugi-Regular.ttf");
        if let Err(e) = vm.fonts.set_eng_font(&bytes) {
            eprintln!("font eng: {}", e);
        }
    }
    // Register the bundled OFL fonts (DotGothic16 = small face, Kosugi =
    // large face), relative to the workspace root.
    for (path, kind) in [
        ("frontend/fonts/DotGothic16-Regular.ttf", "small"),
        ("frontend/fonts/Kosugi-Regular.ttf", "large"),
    ] {
        match std::fs::read(path) {
            Ok(bytes) => {
                let r = if kind == "small" {
                    vm.fonts.set_small_font(&bytes)
                } else {
                    vm.fonts.set_large_font(&bytes)
                };
                if let Err(e) = r {
                    eprintln!("font {}: {}", kind, e);
                }
            }
            Err(e) => eprintln!("font {} ({}): {}", kind, path, e),
        }
    }
    let mut result = vm.run_mes(&script);

    // Park/resume loop fed by the scripted key sequence.
    let mut queue: VecDeque<u32> = unescape_keys(&keys).into_iter().map(map_key).collect();
    let mut fed = 0usize;
    while vm.is_parked() && fed < 10_000 {
        match queue.pop_front() {
            Some(evt) => {
                fed += 1;
                vm.push_input(evt);
                result = vm.tick();
                if let Err(e) = &result {
                    if !e.parked {
                        break; // hard stop
                    }
                }
            }
            None => break, // parked, but no more keys to feed
        }
    }

    let fb = vm.graphics.to_bgra();
    let nonblack = fb.iter().filter(|&&p| (p & 0x00FF_FFFF) != 0).count();
    let indexed = vm.graphics.non_black_count();
    let pal_used = vm
        .graphics
        .palette
        .iter()
        .filter(|&&[b, g, r, _]| b != 0 || g != 0 || r != 0)
        .count();
    write_png(&out_path, &fb).unwrap_or_else(|e| {
        eprintln!("failed to write {}: {}", out_path, e);
        std::process::exit(1);
    });

    println!("script : {}", script);
    println!("png    : {}", out_path);
    println!("result : {}", match &result {
        Ok(()) => "finished".to_string(),
        Err(e) if e.parked => format!("parked ({})", e.message),
        Err(e) => format!("stopped: {}", e.message),
    });
    println!("parked : {} ({:?})", vm.is_parked(), vm.park_reason());
    println!("keys fed: {}", fed);
    println!("non-black pixels: {} / {}", nonblack, fb.len());
    println!("screen surface non-zero indices: {} / {}", indexed, 640 * 400);
    println!("palette entries with colour: {} / 256", pal_used);
    println!("\n-- debug state --\n{}", vm.debug_state());
    println!("\n-- syscall trace --");
    for line in vm.take_trace() {
        println!("{}", line);
    }
}