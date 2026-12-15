//! Hex-dump a MES script entry from an archive, with offsets.
use std::fs::File;
use ai5_core::{Archive, Compression};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arc_path = &args[1];
    let name = &args[2];
    let mut arc = Archive::open(File::open(arc_path).expect("open")).expect("parse");
    let dec = arc.read_by_name(name, Compression::Lzss).expect("read lzss");
    println!("{}: {} bytes", name, dec.len());
    for (i, chunk) in dec.chunks(16).enumerate() {
        print!("{:08x}  ", i * 16);
        for b in chunk {
            print!("{:02x} ", b);
        }
        let ascii: String = chunk.iter().map(|b| {
            if b.is_ascii_graphic() || *b == b' ' { *b as char } else { '.' }
        }).collect();
        println!("  {}", ascii);
    }
}