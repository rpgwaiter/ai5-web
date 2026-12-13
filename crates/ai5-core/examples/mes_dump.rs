use std::fs::File;
use ai5_core::{Archive, Compression};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arc_path = &args[1];
    let name = &args[2];
    let n: usize = args.get(3).map(|s| s.parse().unwrap()).unwrap_or(256);
    let mut arc = Archive::open(File::open(arc_path).expect("open")).expect("parse");
    let raw = arc.read_by_name(name, Compression::Raw).expect("read raw");
    let dec = arc.read_by_name(name, Compression::Lzss).expect("read lzss");
    println!("{name}: raw {} bytes, decompressed {} bytes", raw.len(), dec.len());
    println!("-- raw head --");
    for c in raw[..n.min(raw.len())].chunks(16) { println!("{}", c.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")); }
    println!("-- decompressed head --");
    for c in dec[..n.min(dec.len())].chunks(16) { println!("{}", c.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")); }
}
