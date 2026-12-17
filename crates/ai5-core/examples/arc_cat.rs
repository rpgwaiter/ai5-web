//! Dev tool: print one archive entry's raw bytes as hex.
//!
//! Usage: arc_cat <archive> <entry> [--offset N] [--len N]

use std::env;
use std::fs::File;

use ai5_core::{Archive, Compression};

fn main() {
    let mut args = env::args().skip(1);
    let archive_path = args.next().expect("usage: arc_cat <archive> <entry>");
    let entry = args.next().expect("usage: arc_cat <archive> <entry>");
    let mut offset = 0usize;
    let mut len = usize::MAX;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--offset" => offset = a2usize(args.next()),
            "--len" => len = a2usize(args.next()),
            _ => eprintln!("arc_cat: unknown arg {a}"),
        }
    }
    let f = File::open(archive_path).expect("open archive");
    let mut arc = Archive::open(f).expect("parse archive");
    // MES scripts and DATA are byte-aligned LZSS in YU-NO.
    let data = arc
        .read_by_name(&entry, Compression::Lzss)
        .expect("read entry");
    let slice = &data[offset.min(data.len())..];
    let slice = &slice[..(len.min(slice.len()))];
    for (i, chunk) in slice.chunks(16).enumerate() {
        let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        println!("{:08x}  {}", i * 16, hex.join(" "));
    }
}

fn a2usize(arg: Option<String>) -> usize {
    arg.expect("missing number").parse().expect("parse number")
}