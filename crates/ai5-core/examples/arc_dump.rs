use std::fs::File;
use ai5_core::Archive;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let all = args.iter().any(|a| a == "--all");
    let path = args
        .iter()
        .find(|a| a.as_str() != "--all")
        .cloned()
        .expect("usage: arc_dump <archive> [--all]");
    let arc = Archive::open(File::open(&path).expect("open")).expect("parse");
    println!("{} entries, archive size {}", arc.entries().len(), arc.archive_size());
    let iter: Box<dyn Iterator<Item = &ai5_core::Entry>> =
        if all { Box::new(arc.entries().iter()) } else { Box::new(arc.entries().iter().take(12)) };
    for (i, e) in iter.enumerate() {
        println!("{i:4}  {:<16} off={:#010x} size={}", e.name_lossy(), e.offset, e.size);
    }
    if !all {
        let last = arc.entries().last().unwrap();
        println!("last  {:<16} off={:#010x} size={}", last.name_lossy(), last.offset, last.size);
    }
}
