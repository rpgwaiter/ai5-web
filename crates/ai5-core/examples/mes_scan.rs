//! Scan every script in a MES archive for text keywords.
//!
//! ```text
//! cargo run -p ai5-core --example mes_scan -- Games/YUNO/zMES.ARC downstairs yuuki mio
//! ```
//!
//! Decompresses each entry (LZSS) and reports the entries whose bytes contain
//! any keyword (case-insensitive) as a printable-ASCII run. English builds
//! store dialogue as half-width (1 byte/char) text, so keywords appear as
//! plain ASCII inside the bytecode.

use std::fs::File;
use ai5_core::{Archive, Compression};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args
        .first()
        .cloned()
        .expect("usage: mes_scan <archive> [keywords...]");
    let keywords: Vec<String> = if args.len() > 1 {
        args[1..].iter().map(|k| k.to_ascii_lowercase()).collect()
    } else {
        vec![
            "downstairs".into(),
            "investigate".into(),
            "yuuki".into(),
            "yuki".into(),
            "mio".into(),
            "talk".into(),
            "takuya".into(),
            "rooftop".into(),
            "hall".into(),
            "leave".into(),
        ]
    };

    let mut arc = Archive::open(File::open(&path).expect("open archive")).expect("parse archive");
    let names: Vec<String> = arc.entries().iter().map(|e| e.name_lossy()).collect();

    let mut total_hits = 0;
    for (i, name) in names.iter().enumerate() {
        let Ok(data) = arc.read(i, Compression::Lzss) else {
            continue;
        };
        // Collect printable-ASCII runs of length >= 4 and test them.
        let mut hits: Vec<String> = Vec::new();
        let mut run: Vec<u8> = Vec::new();
        let mut check = |run: &Vec<u8>, hits: &mut Vec<String>| {
            if run.len() >= 4 {
                let s = String::from_utf8_lossy(run).to_ascii_lowercase();
                for kw in &keywords {
                    if s.contains(kw.as_str()) && !hits.contains(kw) {
                        hits.push(kw.clone());
                    }
                }
            }
        };
        for &b in &data {
            if b.is_ascii_graphic() || b == b' ' {
                run.push(b);
            } else {
                check(&run, &mut hits);
                run.clear();
            }
        }
        check(&run, &mut hits);
        if !hits.is_empty() {
            hits.sort();
            println!("{:>4}  {:<18}  {}", i, name, hits.join(", "));
            total_hits += 1;
        }
    }
    eprintln!("{} of {} entries matched", total_hits, names.len());
}