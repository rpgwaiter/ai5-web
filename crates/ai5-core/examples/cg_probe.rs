//! Dev tool: decode a GP8 image from an archive and dump its palette and
//! sample pixels (one line per pixel: x, y, index, palette RGB).
//!
//! Usage: cg_probe <archive> <entry> [--at x,y]... [--dump-rgb out.bin]
//! `--dump-rgb` writes width*height*3 RGB bytes (through the image palette),
//! for pixel-exact comparison against rendered framebuffers.

use std::env;
use std::fs::File;
use ai5_core::{Archive, Compression, gp8};

fn main() {
    let mut args = env::args().skip(1);
    let archive_path = args.next().expect("usage: cg_probe <archive> <entry> [--at x,y]");
    let entry = args.next().expect("usage: cg_probe <archive> <entry> [--at x,y]");
    let mut at: Vec<(i32, i32)> = Vec::new();
    let mut dump_rgb: Option<String> = None;
    while let Some(a) = args.next() {
        if let Some(rest) = a.strip_prefix("--at=") {
            let mut it = rest.split(',');
            let x: i32 = it.next().unwrap().parse().unwrap();
            let y: i32 = it.next().unwrap().parse().unwrap();
            at.push((x, y));
        } else if let Some(rest) = a.strip_prefix("--dump-rgb=") {
            dump_rgb = Some(rest.to_string());
        }
    }
    let mut arc = Archive::open(File::open(&archive_path).expect("open")).expect("parse");
    let data = arc.read_by_name(&entry.to_ascii_uppercase(), Compression::Raw).expect("read raw");
    let img = gp8::decode(&data).expect("decode");
    println!("{}: {}x{} at ({},{})", entry, img.width, img.height, img.x, img.y);
    // Palette summary: first 16 entries and any non-zero entries.
    for i in 0..256 {
        let c = img.palette[i];
        if c != [0, 0, 0, 0] {
            println!("pal[{i:3}] = B{} G{} R{}", c[0], c[1], c[2]);
        }
    }
    if let Some(path) = &dump_rgb {
        let mut out = Vec::with_capacity(img.pixels.len() * 3);
        for &idx in &img.pixels {
            let c = img.palette[idx as usize];
            out.push(c[2]); // R
            out.push(c[1]); // G
            out.push(c[0]); // B
        }
        std::fs::write(path, &out).unwrap_or_else(|e| panic!("write {path}: {e}"));
        println!("wrote {} RGB bytes to {path}", out.len());
    }
    if at.is_empty() {
        // Sample a coarse grid of pixels.
        for y in (0..img.height).step_by(40) {
            for x in (0..img.width).step_by(80) {
                let idx = img.pixels[y as usize * img.width as usize + x as usize];
                let c = img.palette[idx as usize];
                println!("px ({x:4},{y:3}) idx={idx:3}  B{} G{} R{}", c[0], c[1], c[2]);
            }
        }
    } else {
        for &(x, y) in &at {
            let idx = img.pixels[y as usize * img.width as usize + x as usize];
            let c = img.palette[idx as usize];
            println!("px ({x},{y}) idx={idx:3}  B{} G{} R{}", c[0], c[1], c[2]);
        }
    }
}