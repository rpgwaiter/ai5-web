//! Temporary diagnostic: find `VOICE_`/`SFX\` references in a MES archive and
//! dump the bytes around them, so the surrounding SYS opcode can be read.
//!
//! ```text
//! cargo run -p ai5-core --example voice_ctx -- Games/YUNO/zMES.ARC VOICE_C
//! ```

use std::fs::File;

use ai5_core::{Archive, Compression};

fn main() {
    let path = std::env::args().nth(1).expect("usage: voice_ctx <archive> [needle]");
    let needle = std::env::args().nth(2).unwrap_or_else(|| "VOICE_".to_string());
    let mut arc = Archive::open(File::open(&path).expect("open")).expect("parse");
    let n = arc.entries().len();
    let needle_b = needle.as_bytes().to_vec();

    let mut shown = 0;
    for i in 0..n {
        let data = arc
            .read(i, Compression::Lzss)
            .unwrap_or_else(|_| arc.read(i, Compression::Raw).unwrap_or_default());
        let name = arc.entries()[i].name_lossy();
        // Find every occurrence of the needle in this script.
        let mut off = 0usize;
        while let Some(p) = find(&data, &needle_b, off) {
            if shown >= 12 {
                println!("(more matches omitted)");
                return;
            }
            shown += 1;
            let start = p.saturating_sub(24);
            let end = (p + needle_b.len() + 20).min(data.len());
            println!("\n-- {} @ script {} match {}", name, i, p);
            let ctx = &data[start..end];
            println!("hex:   {}", hex(ctx));
            println!("ascii: {}", ascii(ctx));
            off = p + 1;
        }
    }
    if shown == 0 {
        println!("no matches");
    }
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() || from + needle.len() > hay.len() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x} ", x)).collect()
}

fn ascii(b: &[u8]) -> String {
    b.iter()
        .map(|&c| if c.is_ascii_graphic() || c == b' ' { (c as char).to_string() } else { ".".into() })
        .collect()
}
