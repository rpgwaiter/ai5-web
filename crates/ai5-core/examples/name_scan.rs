//! Temporary diagnostic: scan game archives for track-name strings.
//!
//! ```text
//! YUNO_GAME_DIR="$PWD/Games/YUNO" cargo run -p ai5-core --example name_scan -- MES.ARC
//! ```
//!
//! Reads every entry (trying LZSS then raw), looks for the ASCII marker
//! `YUNO`, and prints the track-name strings that follow it.

use std::fs::File;

use ai5_core::{Archive, Compression};

fn main() {
    let dir = std::env::var_os("YUNO_GAME_DIR").expect("set YUNO_GAME_DIR");
    let path = std::env::args().nth(1).unwrap_or_else(|| "MES.ARC".to_string());
    let full = std::path::PathBuf::from(dir).join(path);
    let mut arc = Archive::open(File::open(full).expect("open")).expect("parse");

    let mut found: Vec<String> = Vec::new();
    let mut ok_reads = 0usize;
    let mut fail_reads = 0usize;
    let mut total_bytes = 0usize;
    for i in 0..arc.entries().len() {
        let Ok(data) = arc.read(i, Compression::Lzss).or_else(|_| arc.read(i, Compression::Raw))
        else {
            fail_reads += 1;
            continue;
        };
        ok_reads += 1;
        total_bytes += data.len();
        // Scan for YUNO (any case) followed by a track-name-ish run of ASCII.
        let mut idx = 0usize;
        while let Some(p) = data[idx..]
            .windows(4)
            .position(|w| w.eq_ignore_ascii_case(b"YUNO"))
        {
            let start = idx + p;
            let mut end = start + 4;
            while end < data.len() && (data[end].is_ascii_alphanumeric() || data[end] == b'_') {
                end += 1;
            }
            if end > start {
                found.push(String::from_utf8_lossy(&data[start..end]).into_owned());
            }
            idx = start + 1;
        }
    }
    // Deduplicate, keep order.
    let mut seen = std::collections::HashSet::new();
    let mut printed = 0;
    for name in found {
        if seen.insert(name.clone()) {
            println!("{name}");
            printed += 1;
        }
    }
    eprintln!(
        "-- {} unique names; reads ok={ok_reads} fail={fail_reads} bytes={total_bytes}",
        printed
    );
}