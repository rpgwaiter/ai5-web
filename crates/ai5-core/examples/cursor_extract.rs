// Dev tool: extract the cursor images from an engine executable (AI5WIN.EXE)
// and write them as PNG files plus a JSON manifest the frontend loads for its
// CSS cursors. C hands these bitmaps to the OS as hardware cursors
// (`cursor_init` in `src/cursor.c`); the browser equivalent is
// `cursor: url(...) hotspot hotspot`.
//
// Usage: cargo run -p ai5-core --example cursor_extract -- <exe> <outdir>
// Output is game-derived and must stay out of the repo (see .gitignore).

use std::fs;
use std::path::Path;

use ai5_core::cursor::{extract_cursors, CursorImage};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 2 {
        eprintln!("usage: cursor_extract <exe> <outdir>");
        std::process::exit(2);
    }
    let exe = fs::read(&args[0]).unwrap_or_else(|e| {
        eprintln!("cannot read {}: {}", args[0], e);
        std::process::exit(1);
    });
    let cursors = extract_cursors(&exe).unwrap_or_else(|e| {
        eprintln!("extraction failed: {}", e);
        std::process::exit(1);
    });
    let out = Path::new(&args[1]);
    fs::create_dir_all(out).unwrap_or_else(|e| {
        eprintln!("cannot create {}: {}", args[1], e);
        std::process::exit(1);
    });

    let mut manifest = String::from("{\n  \"source\": ");
    manifest.push_str(&json_string(&Path::new(&args[0]).file_name().unwrap().to_string_lossy()));
    manifest.push_str(
        ",\n  \"cursors\": [\n",
    );
    let mut written = 0;
    for (i, c) in cursors.iter().enumerate() {
        match c {
            Some(img) => {
                let name = format!("cursor{}.png", i);
                fs::write(out.join(&name), png_encode(img)).unwrap_or_else(|e| {
                    eprintln!("cannot write {}: {}", name, e);
                    std::process::exit(1);
                });
                manifest.push_str(&format!(
                    "    {{\"index\": {}, \"width\": {}, \"height\": {}, \"hotspot_x\": {}, \"hotspot_y\": {}, \"file\": {}}},\n",
                    i, img.width, img.height, img.hotspot_x, img.hotspot_y, json_string(&name)
                ));
                written += 1;
            }
            None => {
                // C logs a WARNING here and leaves the slot NULL; the frontend
                // falls back to the system pointer for that index.
                println!("cursor {}: skipped (undecodable)", i);
            }
        }
    }
    // Trim the trailing comma and close the array/object.
    if manifest.ends_with(",\n") {
        manifest.truncate(manifest.len() - 2);
    }
    manifest.push_str("\n  ]\n}\n");
    fs::write(out.join("manifest.json"), manifest).expect("manifest write failed");
    println!(
        "wrote {} cursor PNG(s) + manifest.json to {}",
        written, args[1]
    );
}

fn json_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

// ---------------------------------------------------------------- PNG encoder
//
// Minimal encoder for 8-bit RGBA images: one IDAT with *stored* (uncompressed)
// DEFLATE blocks. Cursors are small, so compression is not worth the code.

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (n, e) in table.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *e = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &x in data {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + 4 + data.len() + 4);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&[&kind[..], data].concat()).to_be_bytes());
    out
}

fn png_encode(img: &CursorImage) -> Vec<u8> {
    let w = img.width as usize;
    let h = img.height as usize;
    // Scanlines: filter byte 0 (None) + the RGBA row.
    let mut raw = Vec::with_capacity(h * (1 + w * 4));
    for row in 0..h {
        raw.push(0);
        raw.extend_from_slice(&img.pixels[row * w * 4..(row + 1) * w * 4]);
    }
    // zlib stream: header, stored blocks (max 65535 bytes each), Adler-32.
    let mut idat = vec![0x78, 0x01];
    let mut offset = 0;
    loop {
        let len = (raw.len() - offset).min(65535);
        let final_block = offset + len >= raw.len();
        idat.push(if final_block { 1 } else { 0 });
        idat.extend_from_slice(&(len as u16).to_le_bytes());
        idat.extend_from_slice(&(!(len as u16)).to_le_bytes());
        idat.extend_from_slice(&raw[offset..offset + len]);
        offset += len;
        if final_block {
            break;
        }
    }
    idat.extend_from_slice(&adler32(&raw).to_be_bytes());

    // IHDR: width, height, 8-bit depth, colour type 6 (RGBA), defaults.
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(img.width).to_be_bytes());
    ihdr.extend_from_slice(&(img.height).to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // colour type RGBA
    ihdr.push(0); // compression (deflate)
    ihdr.push(0); // filter method
    ihdr.push(0); // no interlace

    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    png.extend_from_slice(&chunk(b"IHDR", &ihdr));
    png.extend_from_slice(&chunk(b"IDAT", &idat));
    png.extend_from_slice(&chunk(b"IEND", &[]));
    png
}