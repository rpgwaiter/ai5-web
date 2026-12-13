use std::fs::File;
use ai5_core::Archive;

fn main() {
    let path = std::env::args().nth(1).expect("usage: arc_dump <archive>");
    let arc = Archive::open(File::open(&path).expect("open")).expect("parse");
    println!("{} entries, archive size {}", arc.entries().len(), arc.archive_size());
    for (i, e) in arc.entries().iter().take(12).enumerate() {
        println!("{i:4}  {:<16} off={:#010x} size={}", e.name_lossy(), e.offset, e.size);
    }
    let last = arc.entries().last().unwrap();
    println!("last  {:<16} off={:#010x} size={}", last.name_lossy(), last.offset, last.size);
}
