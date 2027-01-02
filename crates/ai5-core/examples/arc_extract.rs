//! Extract named entries from an AI5 archive to files (for A/B analysis).
//! Usage: cargo run -p ai5-core --example arc_extract -- <archive> <outdir> <name>...
use ai5_core::{Archive, Compression};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: arc_extract <archive> <outdir> <name>...");
    let outdir = args.next().expect("usage: arc_extract <archive> <outdir> <name>...");
    fs::create_dir_all(&outdir).ok();
    let mut arc = Archive::open(File::open(&path).expect("open")).expect("parse");
    for name in args {
        // SE clips are stored raw (already PCM); try Raw then Lzss.
        let bytes = arc
            .read_by_name(&name, Compression::Raw)
            .or_else(|_| arc.read_by_name(&name, Compression::Lzss))
            .unwrap_or_else(|e| panic!("read {name}: {e}"));
        let p = Path::new(&outdir).join(&name);
        let mut f = File::create(&p).expect("create");
        f.write_all(&bytes).expect("write");
        println!("{name}: {} bytes", bytes.len());
    }
}