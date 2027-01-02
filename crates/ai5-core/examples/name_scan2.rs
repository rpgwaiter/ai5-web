// Scan every MES in the archive for a target byte string (e.g. "DEMO.MES").
use std::fs::File;
use ai5_core::{Archive, Compression};
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arc_path = &args[1];
    let needle = args.get(2).cloned().unwrap_or_else(|| "DEMO".to_string());
    let nb = needle.to_ascii_uppercase().into_bytes();
    let mut arc = Archive::open(File::open(arc_path).expect("open")).expect("parse");
    let n = arc.entries().len();
    for i in 0..n {
        let name = arc.entries()[i].name.clone();
        let Ok(dec) = arc.read(i, Compression::Lzss) else { continue };
        let mut found = None;
        for j in 0..dec.len().saturating_sub(nb.len()) {
            if &dec[j..j + nb.len()] == nb.as_slice() {
                found = Some(j);
                break;
            }
        }
        if let Some(pos) = found {
            let nm = String::from_utf8_lossy(&name);
            println!("{nm}: hit at {pos:#x}");
        }
    }
}